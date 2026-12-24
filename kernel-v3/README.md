# RustOS kernel-v3 - unified kernel and Desktop GUI

`kernel-v3` is the integration core for the RustOS Desktop MVP: the kernel-v2
memory/paging base combined with the single `rustos-cpu` CPU layer, the
`rustos-console` framebuffer console, the `rustos-shell` shell engine, the
read-only AHCI/FAT32 stack through `rustos-vfs`, and the `rustos-pe-kernel`
ring-3 PE service. It is a `no_std` UEFI application
(`x86_64-unknown-uefi`) with a host-testable library half.

Two modes are built from the same source:

| Mode | Feature | Launcher | What boots |
|---|---|---|---|
| Stage-1 text kernel | (none) | `./run.sh` | framebuffer text console, PS/2 + COM1 shell |
| RustOS Desktop MVP | `gui` | `./run-gui.sh` / `./run-gui.sh --test` | splash, desktop, windows, GUI terminal and File Manager |

Both keep the same Stage-1 invariants: one `rustos-cpu` GDT/TSS/IDT/PIC/PIT,
the kernel's own CR3 with a real `#PF` proof, the framebuffer console, the
AHCI/FAT32 VFS, the shell, ring-3 `demo.exe`, a preemptive background thread
and ACPI shutdown. The background thread exists only for the 100-tick PIT
preemption proof and is retired with `sched::exit()` right after it, so the
GUI/shell controller thread runs alone.

## Current desktop build

See the [current controls and verification commands](../README.md). The GUI
uses a private 1 MiB foreground stack and an optional absolute tablet. The
separate data drive is described in [vm](../vm/README.md). The previous
integration notes and transcripts below document the original Stage 1 build.

## Design

### One CPU layer

`rustos-cpu` (local path dependency, `../cpu`) is the only owner of:

- GDT/TSS (kernel and user selectors, `rsp0`, IST1 for `#DF`);
- the 256-entry IDT and exception stubs;
- the 8259 PIC pair remapped to vectors 32..47;
- the 8254 PIT at 100 Hz;
- the preemptive round-robin scheduler (8 slots, 1-tick quantum).

kernel-v3 has no second `gdt.rs`, `idt.rs`, `pic.rs` or PIT implementation.
Exception-related code in kernel-v3 only *edits* the existing rustos-cpu IDT:
`src/pf_test.rs` temporarily replaces gate 14 for the controlled paging proof
and restores it; `src/pe_host.rs` writes the DPL-3 `int 0x80` gate for the PE
service (no `LIDT`, no second table).

### Own address space

The UEFI stub saves the firmware memory map. After `ExitBootServices` the
kernel:

1. builds the frame allocator from conventional-memory descriptors and carves
   a 256 KiB heap;
2. enables `EFER.NXE`;
3. builds a fresh PML4 with the `rustos-mm`-derived paging code from
   kernel-v2;
4. identity maps every firmware descriptor, plus the GOP framebuffer
   explicitly (OVMF's Boot Services map does not reliably cover it);
5. loads CR3 and confirms it is active;
6. reuses the heap, then runs map/write/read/unmap and a real expected `#PF`
   through the active page tables.

The AHCI ABAR is an MMIO window the driver needs after the switch; the storage
bring-up identity maps its 8 KiB explicitly in the same PML4 before touching a
register.

### Console and shell engine

`rustos-shell` (`../shell`) is the shell engine: the line editor, the parser,
the dispatcher and the `ConsoleSink` / `KeyInput` traits. kernel-v3's
`src/sink.rs` owns the hardware and implements the traits with zero-sized
adapters:

- `KernelOut` writes to the global sink: `rustos-console`'s framebuffer
  console (RAM backbuffer + dirty rectangles + COM1 mirror), collapsing the
  CR of a CRLF pair because the COM1 mirror already expands LF;
- `KernelKeys` polls the PS/2 keyboard first and falls back to COM1.

The shell never owns the console, so kernel messages, exception reports and
the background thread keep using the same sink. Access is serialized by
disabling interrupts on this single-core kernel; a re-entrant write falls back
to COM1.

`KernelHandler` implements `rustos_shell::CommandHandler` over the kernel
state: the address space and heap for `mem`/`paging`/`selftest`, the mounted
filesystem for `dir`/`cd`/`type`, and the PE service for `run demo.exe`.

### Storage and VFS

`rustos-storage` provides PCI discovery, the AHCI driver and the read-only
FAT32 parser; `rustos-vfs` adds the path model, cwd and the `dir`/`cd`/`type`
helpers. kernel-v3 keeps exactly one mounted `Vfs` instance for its lifetime.

Bring-up (`src/storage.rs`) runs after the CR3 switch and before interrupts are
unmasked:

- `find_ahci()` + `enable_memory_and_bus_master()`;
- identity-map the AHCI ABAR in the kernel page tables;
- `Ahci::new` over a static, 4 KiB-aligned `Dma` buffer in the kernel image
  (identity mapped like the rest of the kernel);
- probe each implemented port with `open_port` (IDENTIFY), probe FAT32 without
  consuming the driver, then `Vfs::mount` the first FAT32 volume found.

In the QEMU verification the boot medium is a GPT disk with a FAT32 ESP, so
AHCI port 0 is the volume the kernel itself was booted from. Nothing is
written: the VFS is read-only by construction.

### Ring-3 PE service

`rustos-pe-kernel` (`../pe-kernel`) runs a PE32+ at CPL 3 without owning any
descriptor table or page-table root. `src/pe_host.rs` implements its
`PeKernelHost` trait:

- `alloc_user_frame` takes a frame from kernel-v3's `FrameAllocator` and
  zeroes it (physical RAM is identity mapped);
- `map_user_page` adds a 4 KiB `USER` (+`WRITABLE`/`NX`) leaf to kernel-v3's
  PML4 and invalidates the TLB entry;
- `translate_user` uses the same address space;
- `register_user_range` records the image/thunk/stack ranges;
- `console_sink` is `sink::write_bytes`;
- `install_syscall_gate` writes the DPL-3 `int 0x80` gate into the rustos-cpu
  IDT;
- `prepare_ring3_entry` lends a dedicated 16 KiB stack as `TSS.rsp0` and
  returns rustos-cpu's user selectors (`CS=0x1b`, `SS=0x23`);
- `process_exited` records the `ExitProcess` code.

The current host reads PE images from FAT32 and uses the embedded demo
only as a fallback. A fresh process root isolates each invocation. On
exit, fault or timeout the host switches back to the kernel root and
releases the user mappings, tables and input buffer.

### Scheduler, background thread and preemption proof

The shell runs in scheduler thread 0 (the controller/main context). One
background kernel thread runs on a static 16 KiB stack, increments an atomic
counter and periodically prints its progress. IRQ0 is unmasked and, after a
100-tick window, the kernel requires:

- at least 20 PIT ticks;
- at least 10 real context switches;
- non-zero background-thread progress.

The observed runs had 100 ticks, 100 switches and 42-66 background iterations.
Once the evidence passes, `BACKGROUND_STOP` is set and the kernel waits
(bounded) for `sched::thread_state(background) == Dead`, logging
`SCHED: background thread 1 exited; controller thread 0 owns the CPU`. The
evidence policy is host-tested in `src/preemption.rs`.

### GUI desktop (Stage 2, feature `gui`)

`src/gui.rs` embeds the finished `rustos-gui` foundation (path dependency
`../gui`, used unchanged) in the kernel:

- **Framebuffer and present path.** The UEFI stub tries to switch the GOP to
  1024x768 (falling back to 800x600, then the firmware mode) with its own
  `SetMode` helper before `GopInfo::capture`. The verified OVMF run selected
  1024x768. The GUI gets a *second* RAM backbuffer, separate from the text
  console's, so both are plain non-aliasing slices. All drawing goes through
  `rustos_gui::paint` into that RAM surface; only dirty rectangles are copied
  to GOP VRAM with `Surface::blit_to`.
- **Boot flow.** The text console shows the complete Stage-1 boot log
  (CPU layer, CR3, VFS, preemption). Then the GUI paints the splash for 2 s
  (only the progress bar is presented), initialises the mouse, and shows the
  desktop with the bottom panel (Start button, focused-window title, live
  CMOS clock), Start menu and mouse cursor. `sink::enter_gui()` switches later
  kernel output from the text console to the GUI terminal + COM1.
- **PS/2 mouse with IRQ12.** `rustos-console` initialised the keyboard first.
  `src/ps2.rs` then re-enables the aux port, negotiates IntelliMouse 4-byte
  packets when available, and leaves IRQ12 unmasked (`IRQ1` stays polled).
  `src/ps2_irq.rs` replaces exactly IDT gate 44 of the single `rustos-cpu`
  IDT (no second IDT/GDT, no `LIDT`): a naked stub saves the volatile
  registers, calls a `sysv64` handler that checks the i8042 status, reads
  `0x60` only for aux data, queues the byte and sends the slave+master EOI.
  The GUI loop feeds queued bytes to `rustos_gui::input::MouseParser` and
  `Ui::handle_mouse`. Keyboard bytes are decoded by `KeyDecoder` in the same
  pump; COM1 remains an input fallback.
- **Windows.** `rustos_gui::Ui` owns the window manager: z-order, focus,
  raise-on-click, title-bar dragging with clamping, close buttons and the
  Start menu. Terminal, File Manager and About (with clock/uptime/mouse
  readout) are opened from the menu.
- **Terminal app.** The `rustos-gui` terminal widget is the scrollback, but
  kernel-v3 owns the input line (`src/gui_term.rs`, host-tested) and sends
  every submitted line through `rustos_shell::parse` to the same
  `KernelHandler` as the text shell. `help`, `dir`, `cd`, `type`,
  `run demo.exe`, `mem`, `ticks`, `paging`, `clear`, `selftest`, `reboot` and
  `shutdown` all work in the window. `dir`/`cd`/`type` read the mounted FAT32
  VFS. The output sink writes to the terminal and mirrors COM1.
  `run demo.exe` executes the embedded PE at CPL 3 through `rustos-pe-kernel`;
  its `WriteFile` bytes go through the global console sink, which in GUI mode
  queues into the same terminal (plus COM1), and `ExitProcess(0)` returns to
  the terminal. For `run` the final exit line is buffered until the queued PE
  lines are drained so the window keeps the real order. The ring-3 run
  briefly blocks the event loop with interrupts disabled; every other
  command is non-blocking.
- **File Manager app.** `src/file_browser.rs` (host-tested) holds the real
  listing read from `rustos-vfs` for the current directory. Rows are
  selectable with the mouse wheel/arrow keys, and a double click opens a
  directory (`cd`) or types a text file into the terminal.
- **Clock.** `src/rtc.rs` reads the CMOS RTC; the BCD/12-24h decoding is
  `rustos_gui::clock`. The panel clock and About window refresh at 10 Hz.
- **GUI responsiveness.** The GUI loop performs no COM1 logging per mouse
  packet (only discrete semantic effects such as menu/window/focus/drag/term
  markers are logged), and `rustos_gui::paint` rejects glyphs, strings,
  windows, panel, menu and cursor operations whose rectangles do not meet the
  current dirty clip. Idle input therefore costs a few small clipped repaints,
  not a full-text/full-panel raster pass per packet.

### Shell commands

Integrated in this kernel:

| Command | Behaviour |
|---|---|
| `help` | rustos-shell help text |
| `dir [path]` | VFS directory/file listing (volume label, cwd, entries, summary) |
| `cd <path>` | VFS cwd change, prints the new cwd |
| `type <file>` | reads the file through the VFS into a heap buffer and prints it (binary files are summarized) |
| `run demo.exe` | ring-3 PE (embedded demo.exe), prints the exit code |
| `mem` | frame allocator and heap statistics |
| `ticks` | PIT ticks, scheduler switches, background iterations before retirement |
| `paging` | CR3/PML4 info and a fresh mapping + expected-`#PF` test |
| `clear` | clears the framebuffer console |
| `selftest` | frame/heap/timer/paging checks, then ACPI S5 |
| `reboot` / `shutdown` | reset / ACPI S5 power-off |

`run <other>` is the only remaining stub: it reports that only the embedded
`demo.exe` is available. There is no write command.

## Exact commands

From `outputs/rustos/kernel-v3`:

```sh
# Host-testable core (allocators, paging, memmap, VFS commands, text helpers,
# preemption evidence, GUI terminal editor, File Manager model)
cargo test

# Required UEFI check (library half)
cargo check --target x86_64-unknown-uefi

# Full kernel binary check (zero warnings)
cargo check --target x86_64-unknown-uefi --features uefi

# GUI kernel check (zero warnings)
cargo check --target x86_64-unknown-uefi --features uefi,gui

# Release build, GPT+FAT32 ESP image, QEMU+OVMF q35 512M, delayed shell input,
# serial verification and a QEMU-monitor screendump
./run.sh

# GUI mode: build, GPT+FAT32 ESP image, then either a GTK window for poking
# or the deterministic monitor-driven test with screendumps
./run-gui.sh
./run-gui.sh --test
```

`run.sh` builds `build/kernel-v3.img` with `tools/mkdisk.py` (which reuses
`../boot-next/mkdisk_next.py`'s GPT/FAT32 writers as a module): a 64 MiB GPT
disk whose FAT32 ESP contains `EFI/BOOT/BOOTX64.EFI` (this kernel),
`EFI/RustOS/HELLO.TXT`, `EFI/RustOS/README.TXT` and
`LongFileNameForLfnTest.txt`. QEMU runs exactly:

```sh
qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
  -drive file=build/kernel-v3.img,format=raw,if=ide,index=0,snapshot=on \
  -net none -serial stdio -display none -no-reboot \
  -monitor unix:artifacts/qemu-monitor.sock,server=on,wait=off
```

with a delayed COM1 stream:

```text
help
dir
cd EFI/RustOS
dir
type HELLO.TXT
run demo.exe
mem
ticks
shutdown
```

and, separately, a PS/2 `sendkey` of `paging` through the QEMU monitor (the
COM1 stream never sends that command, so its output proves the i8042 path).

`run-gui.sh --test` builds the same disk image (`build/kernel-v3-gui.img`)
with the GUI kernel and runs `tools/gui_test.py`, which starts:

```sh
qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
  -drive file=build/kernel-v3-gui.img,format=raw,if=ide,index=0,snapshot=on \
  -net none -display none \
  -serial unix:/tmp/rustos-kernel-v3-gui-serial.sock,server=on,wait=off \
  -monitor unix:/tmp/rustos-kernel-v3-gui-monitor.sock,server=on,wait=off \
  -no-reboot
```

and injects `mouse_move`, `mouse_button` and `sendkey` through the monitor
while taking `screendump`s. `./run-gui.sh` (no `--test`) runs the same image in
a visible `-display gtk,gl=off` window with `-serial stdio`.

## Observed result

`cargo test`:

```text
running 22 tests   (src: frame, heap, memmap, paging helpers, preemption, text)
test result: ok. 22 passed; 0 failed
running 4 tests    (tests/fs.rs: dir/cd/type over a generated FAT32 image,
                    buffer limits, no-volume errors)
test result: ok. 4 passed; 0 failed
running 8 tests    (tests/paging.rs: map/translate/unmap, huge pages, limits)
test result: ok. 8 passed; 0 failed
```

`./run.sh`: QEMU exited 0 after ACPI S5. Key serial lines (`serial.log`,
ANSI/OVMF noise removed, CRs stripped):

```text
[gop] 1280x800 pitch=1280 layout=BGRX32 base=0x80000000 size=4096000
CONSOLE: framebuffer 1280x800 (160x50 cells), RAM backbuffer + dirty rects, COM1 mirror
CONSOLE: PS/2 keyboard ready (COM1 input fallback enabled)
GDT: rustos-cpu loaded 7 entries (CS=0x0008 SS=0x0010 TSS=0x0028 rsp0=0x1df3e000)
IDT: 256 gates from rustos-cpu (exceptions 0-31, PIC 32-47, yield 0x30)
PIT: one 8254 channel 0 at 100 Hz (10 ms/tick), scheduler quantum 1 tick(s)
PAGING: CR3 0x000000001f801000 (firmware) -> 0x0000000000140000 (kernel PML4)
PAGING: CR3 confirmed active, code/stack/data reachable through our tables
PAGING: heap still works after CR3 switch (64-byte alloc/write/read/free at 0x100010)
PAGING: access to 0xffff800000001000 raised #PF (error 0x0, CR2 0xffff800000001000), ...
PAGING TEST: OK
VFS: AHCI 00:1f.2 ABAR 0x81010000 (PCI command 0x0007, memory + bus master)
VFS: port 0: "QEMU HARDDISK" 131072 sectors x 512 bytes
VFS: mounted "RUSTOS" on port 0 (124960 clusters of 512 bytes), cwd /
SCHED: PIT preemption ticks=100 switches=100 current_thread=0 background_iterations=42
SCHED: preemption OK (real IRQ0 context switches, background made progress)
SCHED: background thread 1 exited; controller thread 0 owns the CPU
rustos> paging
PAGING: CR3 0x0000000000140000, PML4 physical 0x140000, 2 PML4 entry(s) present [0, 1]
PAGING TEST: OK
rustos> help
RustOS shell commands:
  help              show this help
  dir [path]        list a directory (default: the current one)
  ...
rustos> dir
Volume is RUSTOS
Directory of /

  <DIR>  EFI
        21  LongFileNameForLfnTest.txt
      1555  NvVars

1 dir(s), 2 file(s), 1576 bytes
rustos> cd EFI/RustOS
cwd is now /EFI/RustOS
rustos> dir
Volume is RUSTOS
Directory of /EFI/RustOS

        38  HELLO.TXT
        38  README.TXT

0 dir(s), 2 file(s), 76 bytes
rustos> type HELLO.TXT
hello from the kernel-v3 FAT32 volume
rustos> run demo.exe
[pe-kernel] int 0x80: syscall 3 from CPL=3 (CS=0x1b)
[pe-kernel] int 0x80: syscall 1 from CPL=3 (CS=0x1b)
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[pe-kernel] int 0x80: syscall 2 from CPL=3 (CS=0x1b)
[pe-kernel] ExitProcess(0) requested from ring 3
PE-KERNEL: demo.exe exited with code 0 (ExitProcess=Some(0), 3 user range(s), CPL3)
rustos> mem
MEM: frames managed=130758 free=117257 allocated=13501 alloc_calls=72 free_calls=13
MEM: heap total=256 KiB free=256 KiB used=0 KiB allocs=6 frees=6
rustos> ticks
TICKS: pit=1443 (~100 Hz) context_switches=102 current_thread=0 background_iterations=42
rustos> shutdown
SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)
```

`NvVars` appears in the root listing because OVMF stores its non-volatile
variables on the ESP; QEMU runs with `snapshot=on`, so the image on disk is
unchanged.

The QEMU screendump is `artifacts/kernel-v3-screen.ppm` (and the converted
`artifacts/kernel-v3-screen.png`): 1280x800, showing the framebuffer console
with the boot log, scheduler proof, the PS/2 `paging` transcript, `help`,
`dir`, `cd`, `dir`, `type` and the ring-3 `run demo.exe` output.

### GUI mode (`./run-gui.sh --test`)

QEMU exited 0 after the guest's ACPI S5 shutdown. The guest selected
1024x768 (OVMF offered it) and the driver's summary was:

```text
GOP: 1024x768, cursor starts at (512, 384)
stage: splash captured
stage: desktop captured
stage: start menu open
stage: terminal 'dir' captured
stage: terminal 'cd' + 'type' over the FAT32 VFS
stage: terminal 'run demo.exe' captured
stage: file manager captured
stage: file manager double-click opened a text file in the terminal
stage: about window captured

gui-splash.ppm: 1024x768, 51 unique colours, 786432 non-black pixels
gui-desktop.ppm: 1024x768, 73 unique colours, 786432 non-black pixels
gui-menu.ppm: 1024x768, 79 unique colours, 786432 non-black pixels
gui-terminal-dir.ppm: 1024x768, 106 unique colours, 786432 non-black pixels
gui-terminal-demo.ppm: 1024x768, 105 unique colours, 786432 non-black pixels
gui-files.ppm: 1024x768, 109 unique colours, 786432 non-black pixels
gui-files-open.ppm: 1024x768, 129 unique colours, 786432 non-black pixels
gui-about.ppm: 1024x768, 131 unique colours, 786432 non-black pixels
splash vs desktop: 786432 pixels differ
desktop vs menu: 29002 pixels differ
menu vs terminal_dir: 197566 pixels differ
terminal_dir vs terminal_demo: 11367 pixels differ
terminal_demo vs files: 121349 pixels differ
files vs files_open: 38494 pixels differ
files vs about: 109325 pixels differ

PASS: splash, desktop, start menu, terminal (dir + run demo.exe), file manager
and About verified by screendump; PS/2 mouse + keyboard driven through the
QEMU monitor; ACPI poweroff (QEMU exit 0)
```

Key serial lines from the same run (`artifacts/gui-serial.log`):

```text
[gop] selected 1024x768 mode for the GUI
[gop] 1024x768 pitch=1024 layout=BGRX32 base=0x80000000 size=3145728
[gui] RustOS Desktop MVP on kernel-v3: 1024x768 BGRX32
[gui] splash
[ps2] mouse ready, packets: 4-byte (wheel), IRQ12 enabled (vector 44, gate was 0x1dea52c0)
[gui] desktop ready: 1024x768, work area 1024x736 above the 32-px panel
[menu] open
[wm] open Terminal
[term] cmd=dir
Volume is RUSTOS
Directory of /
  <DIR>  EFI
        21  LongFileNameForLfnTest.txt
      1555  NvVars
1 dir(s), 2 file(s), 1576 bytes
[term] cmd=cd EFI/RustOS
cwd is now /EFI/RustOS
[term] cmd=type HELLO.TXT
hello from the kernel-v3 FAT32 volume
[term] cmd=run demo.exe
[pe-kernel] int 0x80: syscall 3 from CPL=3 (CS=0x1b)
[pe-kernel] int 0x80: syscall 1 from CPL=3 (CS=0x1b)
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[pe-kernel] int 0x80: syscall 2 from CPL=3 (CS=0x1b)
[pe-kernel] ExitProcess(0) requested from ring 3
PE-KERNEL: demo.exe exited with code 0 (ExitProcess=Some(0), 3 user range(s), CPL3)
[wm] open Files
[fm] open LongFileNameForLfnTest.txt
long file name entry
[wm] open About
[gui] exit requested
SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)
```

Screenshots are `artifacts/gui-{splash,desktop,menu,terminal-dir,terminal-demo,files,files-open,about}.ppm`
with PNG conversions next to them (P6 PPM; convert with
`magick artifacts/gui-desktop.ppm artifacts/gui-desktop.png`).

## Files

- `Cargo.toml`, `Cargo.lock` - UEFI binary + host-testable library; local
  `rustos-cpu`, `rustos-console`, `rustos-shell`, `rustos-storage`,
  `rustos-vfs`, `rustos-pe-kernel` and `rustos-gui` path dependencies;
  features `uefi` (binary) and `gui` (desktop mode).
- `src/lib.rs` - host-testable core exports.
- `src/frame.rs`, `src/heap.rs`, `src/memmap.rs`, `src/paging.rs` - adapted
  from kernel-v2 (which ported the paging from `rustos-mm`).
- `src/fs_shell.rs` - `FsShell`: `dir`/`cd`/`type` over an optional `Vfs`,
  writing through the rustos-shell console trait, plus the raw `list_dir`
  callback the File Manager uses; host-tested.
- `src/file_browser.rs` - bounded File Manager listing model with selection
  and scrolling; host-tested.
- `src/gui_term.rs` - GUI terminal input line and history ring; host-tested.
- `src/text.rs` - CRLF collapsing for the console adapter; host-tested.
- `src/preemption.rs` - PIT-preemption evidence policy.
- `src/main.rs` - UEFI stub, GOP capture, backbuffer allocation, memory-map
  save, `ExitBootServices`, `BootInfo`; GUI mode also selects a GOP mode and
  allocates the compositor's second backbuffer.
- `src/kernel.rs` - CPU-layer init, own CR3, storage bring-up, scheduler and
  background thread, preemption proof, the `KernelHandler` command dispatch,
  shutdown/reboot.
- `src/storage.rs` - static AHCI DMA, ABAR identity map, port probing and the
  one mounted FAT32 volume.
- `src/pe_host.rs` - `PeKernelHost` implementation, `int 0x80` gate,
  `TSS.rsp0` stack and repeatable PE execution.
- `src/gui.rs` - the GUI desktop loop: splash, dirty-rect present, terminal
  bridge to the shell handler, File Manager and About integration.
- `src/ps2.rs`, `src/ps2_irq.rs` - i8042 aux-port bring-up, IntelliMouse
  negotiation, the IRQ12 IDT gate + assembly stub + byte queue and the
  combined PS/2 pump.
- `src/idt.rs` - in-place gate edits of the single `rustos-cpu` IDT
  (`int 0x80`, IRQ12); shared with `pe_host`.
- `src/gop_mode.rs` - optional GOP `SetMode` to 1024x768/800x600.
- `src/rtc.rs` - CMOS RTC read for the panel clock and About window.
- `src/sink.rs` - framebuffer + PS/2 + COM1 hardware owner and the
  `KernelOut`/`KernelKeys` adapters for `rustos-shell`.
- `src/vm.rs`, `src/memory.rs` - address-space construction and memory setup.
- `src/paging_test.rs`, `src/pf_test.rs` - map/read/unmap and the one-shot
  expected `#PF` using the rustos-cpu IDT.
- `src/arch.rs` - CR3/TLB/NXE/hlt helpers not already in `rustos-cpu`.
- `tests/paging.rs`, `tests/fs.rs` - host integration tests.
- `tools/mkdisk.py` - GPT+FAT32 ESP image with the kernel and test files.
- `tools/gui_test.py` - headless QEMU GUI driver (monitor input, screendumps,
  PPM/serial assertions).
- `run.sh` - build/stage/QEMU/serial/screendump/PS2 verification.
- `run-gui.sh` - GUI build/stage, GTK window or `--test`.
- `artifacts/` - Stage-1 screendump, GUI screendumps (PPM + PNG) and
  `gui-serial.log`; `serial.log` - the Stage-1 run's serial transcript.

## Verified vs not verified

Verified in this environment (QEMU 10.2.1 + OVMF, q35, 512 MiB):

- Stage-1 `./run.sh`: all serial assertions and QEMU exit 0 after ACPI S5.
- Host `cargo test`: 32 library tests (allocators, paging, memmap, preemption
  evidence, text helpers, GUI terminal editor, File Manager model), 4 VFS
  shell tests and 8 paging tests.
- `cargo check --target x86_64-unknown-uefi` with no features, with
  `uefi`, and with `uefi,gui`: zero warnings.
- GUI `./run-gui.sh --test`: splash, desktop, Start menu, Terminal (`dir`,
  `cd`, `type`, `run demo.exe` with CPL 3 and `ExitProcess(0)`), File Manager
  (real FAT32 listing, double click), About, PS/2 mouse through IRQ12,
  PS/2 keyboard, COM1 transcript and ACPI shutdown (QEMU exit 0), proven by
  the PPM diffs/targeted pixels and the serial markers above, plus 73
  `rustos-gui` host tests including the partial-vs-full dirty-rect regression
  and the drag/close/menu cleanup regression.
- GOP mode switch to 1024x768 under OVMF.

Not verified:

- Real hardware; USB-only keyboards/mice; any non-OVMF firmware.
- The interactive GTK window (`./run-gui.sh`) - only the automated monitor
  path was run in this session.
- 800x600 or other GOP modes (the layout code is resolution-aware, but the
  verified run used 1024x768).
- Title-bar dragging, window close and wheel scrolling in the kernel GUI:
  the driver does not inject those gestures (they are host-tested in
  `rustos-gui` itself and the same `Ui` code runs here).
- Mouse servicing during the ring-3 `run demo.exe` window: interrupts are
  disabled there by design.
- Preemption while executing ring-3 code, writing to the disk, more than one
  PE run per boot, and any Windows GUI application compatibility.

## Current limitations

- Single CPU with the legacy PIC and PIT. The desktop foreground loop waits
  for each PE program. No Win32 windowing or asynchronous process control.
- Read-only boot filesystem. The writable Desktop tree uses a separate
  marked virtio-blk image with two alternating checkpoints.
- DMA requires identity mapping. USB-only physical input needs other drivers.
  Current end-to-end tests run on QEMU with OVMF.
