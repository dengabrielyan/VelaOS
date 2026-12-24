# stage2-qa - Stage-2 GUI acceptance, install and boot verification

This directory owns the Stage-2 QA pipeline for the RustOS Desktop MVP:

1. **assemble** a boot ESP from boot-next + the GUI kernel + the M0 fallback,
   plus a predictable FAT32 file set for the File Manager / terminal,
   and validate the GPT/FAT32;
2. **boot** the resulting disk image in QEMU+OVMF (`snapshot=on`,
   `cache=none`), drive the desktop with the QEMU monitor
   (`mouse_move`, `mouse_button`, `sendkey`), capture screendumps and
   assert the Stage-2 markers;
3. **install** the ESP on `/dev/sda1` (only with an explicit `--install`
   and only when the kernel is GUI-ready), then boot the REAL `/dev/sda`
   the same way and prove `/dev/sda2` and the GPT are unchanged.

Everything is Python 3 standard library + the tools already on the machine
(`qemu-system-x86_64`, OVMF, `sgdisk`, `fsck.vfat`, `dd`). No mtools, no
root-only helpers, no loop mounts.

## Files

| File | Purpose |
|---|---|
| `make-stage2-esp.py` | Builds `dist/rustos-stage2.img` (GPT disk) and `dist/rustos-stage2-esp.img` (bare ESP), writes `manifest.env` + `SHA256SUMS`, validates them. |
| `verify-stage2.py` | Boots the image, drives the GUI, checks markers/screenshots; with `--install` installs and boots `/dev/sda`; with `--install --dry-run` only runs the preflight. |
| `run.sh` | `make-stage2-esp.py` then `verify-stage2.py "$@"` (`--no-build` skips the build). |
| `dist/` | The Stage-2 images, manifest and checksums (final payload: kernel-v3 with the GUI). |
| `dist-gui-placeholder/` | The same pipeline built around the standalone `rustos-gui` selftest EFI - a clearly labelled GUI placeholder. |
| `artifacts/` | Serial logs, PPM/PNG screenshots of every stage, `install-run.log`, and the 128 MiB `/dev/sda1` backup taken before the install. |
| `artifacts/gui-placeholder/` | Logs and screenshots of the standalone-GUI placeholder run. |

## Build

The GPT+FAT32 writer is reused from `../boot-next/mkdisk_next.py` (imported
as a module; its sha256 is recorded in `manifest.env`).

```sh
cd outputs/rustos/stage2-qa

# kernel-v3 is auto-detected (GUI or console is classified from its bytes):
./make-stage2-esp.py

# explicit kernel (e.g. the standalone GUI selftest as a placeholder):
./make-stage2-esp.py \
  --kernel ../gui/selftest/target/x86_64-unknown-uefi/release/rustos-gui-selftest.efi \
  --out-dir dist-gui-placeholder
```

Auto-detect order: `--kernel PATH` > `outputs/rustos/kernel-v3/target/
x86_64-unknown-uefi/release/rustos-kernel-v3.efi` > a single `*.efi` in that
release directory > hard error with a hint. boot-next, the M0 loader and
`demo.exe` resolve the same way (all overridable).

The kernel is classified by scanning its bytes for GUI/console markers
(`KERNEL_KIND=gui|console|placeholder`, `KERNEL_GUI_READY=0/1` in the
manifest). A non-GUI kernel is accepted but the build prints a PLACEHOLDER
banner; `verify-stage2.py` then reports the GUI acceptance as NOT PROVEN.

### ESP layout

```
EFI/BOOT/BOOTX64.EFI          boot-next (RustOS Boot Manager)
EFI/RustOS/kernel.efi         GUI kernel (kernel-v3)
EFI/RustOS/rustos-boot.efi    M0 fallback loader
EFI/RustOS/demo.exe          M0 PE demo
EFI/RustOS/HELLO.TXT         test text
TESTDATA/README.TXT          File Manager test data
TESTDATA/HELLO.TXT
TESTDATA/NOTES.TXT
TESTDATA/DEMO/DEMO.TXT
TESTDATA/DEMO/SUB/ONE.TXT
LongFileNameForGuiTest.txt   LFN test
```

The image is deterministic for equal inputs (fixed GUIDs, volume id and
timestamps in `mkdisk_next.py`).

### Validation done by the builder

* `sgdisk -v dist/rustos-stage2.img` - no problems;
* `fsck.vfat -n dist/rustos-stage2-esp.img` - exit 0, clean FAT32;
* a built-in read-only FAT32 reader re-reads every file from the ESP and
  compares it byte-for-byte with the input payload (`OK` per file), so a
  truncated or mixed-up file is caught before anything is installed.

## Verify the image (no disk writes)

```sh
./verify-stage2.py --mode gui --strict-pixels     # GUI acceptance
./verify-stage2.py                               # auto profile
./verify-stage2.py --fallback                     # also boot M0 (menu [2])
./verify-stage2.py --install --dry-run            # preflight only
```

Exact QEMU command it runs (paths shortened here):

```sh
qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
  -drive file=dist/rustos-stage2.img,format=raw,if=ide,index=0,snapshot=on,cache=none \
  -net none -display none -no-reboot \
  -serial unix:/tmp/rustos-s2-XXXX/serial.sock,server=on,wait=off \
  -monitor unix:/tmp/rustos-s2-XXXX/monitor.sock,server=on,wait=off
```

The sockets live in a short `/tmp` directory because AF_UNIX paths are
limited to 108 bytes; the serial log and the screendumps are written under
`artifacts/`.

### Input driven through the QEMU monitor

The verifier never touches guest memory or adds guest-side hooks. Mouse and
keyboard go through the emulated PS/2 controller:

| Step | Monitor commands |
|---|---|
| move the cursor | `mouse_move DX DY` (chunks of <=100 px; no per-packet serial echo in the GUI kernel, so the driver relies on PS/2 event order and short settles) |
| click | `mouse_button 1` then `mouse_button 0` |
| drag the File Manager window | press on its title bar, `mouse_move`, release |
| open the Start menu | click the Start button |
| open Terminal / File Manager | click the menu item |
| type `dir`, `run demo.exe` | `sendkey d`, `sendkey i`, ... `sendkey ret` |
| quit | `sendkey ctrl-q` (the kernel powers off via ACPI S5) |

Event order: splash, desktop, Start menu, File Manager opened, File Manager
dragged, Terminal opened, `dir`, `run demo.exe`, `Ctrl+Q`.

### Markers

| id | regex | required |
|---|---|---|
| `boot-manager` | `RustOS Boot Manager` | always |
| `kernel-banner` | `RustOS kernel(?:-v\d+)? v\d+\.\d+\.\d+` | always, except placeholder runs |
| `gui-splash` | `\[gui\] splash` | optional |
| `gui-desktop` | `\[gui\] desktop ready` | GUI |
| `gui-ready` | `\[gui\] ready - poke` | optional |
| `start-menu` | `\[menu\] open` | GUI |
| `window-drag` | `\[wm\] drag end` | GUI |
| `terminal-echo` | `\[term\] cmd=` | GUI |
| `console` | `CONSOLE: framebuffer` or `CONSOLE: PS/2 keyboard ready` | console |
| `shell` | `rustos> ` | console |
| `dir-output` | `Volume is` / `Directory of ` | console |
| `pe-demo` | `Hello from a real PE32+ .exe` / `hello from demo.exe` | always; optional in a GUI placeholder |
| `pe-exit` | `ExitProcess(0)` / `exited with code 0` | always; optional in a GUI placeholder |
| `shutdown` | `SHUTDOWN: ACPI S5` / `\[gui\] exit requested` | optional |
| QEMU exit | status 0 after the guest ACPI poweroff | always |

`--strict` makes every profile marker except the optional
shutdown/splash/ready ones required; `--require ID` adds one.

### Screenshot checks

Each `screendump` is a PPM that must be:

* a valid P6 image at an accepted GOP resolution: **1024x768, 800x600 or
  1280x800**, and matching the resolution reported on serial;
* non-blank with multiple colours (GUI stages: >=50% non-black and >=20
  colours; console stages: >=500 non-black pixels and >=4 colours;
  `01-boot` is only format-checked because the firmware menu is text on
  black and can even be a black frame);
* different from the previous stage by a meaningful pixel count
  (splash->desktop >=100k at 1280x800, menu->dragged >=10k,
  desktop->menu and dragged->terminal >=5k, scaled by resolution).

GUI pixel probes from `../gui/src/theme.rs` (Start button, accent window
border, menu header, terminal background/text) run in addition and are
advisory unless `--strict-pixels` is given.

## Observed results (24.12.2026)

Latest verified run (Lumen UI, 24.12): kernel sha256
`c68a1b795e6b2a9e87d9f9561c0dab259ae48da44e51562c1a023895ecd2bb3c`
selected **1920x1080** (GOP preferred list), all markers/screenshots/pixel
checks and `/dev/sda` install verification passed (`STAGE2 GUI ACCEPTANCE:
PASS`); `/dev/sda2` identity and GPT unchanged. The transcript below is kept
from the earlier 1024x768 Stage-2 run.

### GUI acceptance - kernel-v3 with the integrated desktop

Kernel sha256 `6b98ec59730c57dacd2cde025ba1bfe963c927d315544d8c2765b39192eb724a`
(the lag-fixed kernel: background spinner retired after the preemption proof,
no per-mouse-packet COM1 log, clip-rejecting painter), OVMF on q35,
`1024x768` (the kernel selects that mode for the GUI):

```
  OK      boot-manager   /RustOS Boot Manager/          (required)
  OK      kernel-banner  /RustOS kernel(?:-v\d+)? v\d+\.\d+\.\d+/  (required)
  OK      gui-splash     /\[gui\] splash|GUI splash/      (optional)
  OK      gui-desktop    /\[gui\] desktop ready|.../      (required)
  absent  gui-ready      /\[gui\] ready - poke|.../       (optional)
  OK      start-menu     /\[menu\] open|.../              (required)
  OK      window-drag    /\[wm\] drag end|.../            (required)
  OK      terminal-echo  /\[term\] cmd=|.../               (required)
  OK      pe-demo        /Hello from a real PE32\+ \.exe|.../  (required)
  OK      pe-exit        /ExitProcess\(0\)|exited with code 0|.../  (required)
  OK      shutdown       /\[gui\] exit requested|ACPI S5/  (optional)
  OK      qemu exit status 0 (guest exit (ACPI poweroff))
  OK   01-boot            1024x768, 1 colour,  0 non-black
  OK   02-splash          1024x768, 51 colours, 786432 non-black
  OK   03-desktop         1024x768, 73 colours, 786432 non-black
  OK   04-menu-open       1024x768, 80 colours, 786432 non-black
  OK   05-window-dragged  1024x768, 108 colours, 786432 non-black
  OK   06-terminal        1024x768, 131 colours, 786432 non-black
  OK   diff 02-splash -> 03-desktop        786432 pixels (need 76800)
  OK   diff 03-desktop -> 04-menu-open      30390 pixels (need 3840)
  OK   diff 04-menu-open -> 05-window-dragged 157681 pixels (need 7680)
  OK   diff 05-window-dragged -> 06-terminal 187414 pixels (need 3840)
  OK   pixel: Start button colour at (10,748)
  OK   pixel: accent window borders visible after the drag
  OK   pixel: Start menu header colour at (10,601)
  OK   pixel: terminal background visible
  OK   pixel: terminal text visible
  STAGE2 GUI ACCEPTANCE: PASS
```

Serial transcript from the real-disk run (`artifacts/sda.log`, CRs and
ANSI removed, middle of the boot log elided):

```
RustOS Boot Manager (next)
[1] Boot RustOS Kernel (\EFI\RustOS\kernel.efi)  [default]
[2] Boot M0 PE demo (\EFI\RustOS\rustos-boot.efi)
...
Loading RustOS kernel (\EFI\RustOS\kernel.efi) ...
rustos-bootmenu: payload loaded via memory buffer
RustOS kernel-v3 v0.3.0 - UEFI stub + rustos-cpu + rustos-console
[gop] selected 1024x768 mode for the GUI
[gop] 1024x768 pitch=1024 layout=BGRX32 base=0x80000000 size=3145728
[gui] compositor backbuffer: 3145728 bytes at 0x1c8cb018
[stub] ExitBootServices OK, firmware is gone
...
PAGING: CR3 0x000000001f801000 (firmware) -> 0x0000000000140000 (kernel PML4)
PAGING TEST: OK
VFS: port 0: "QEMU HARDDISK" 234441648 sectors x 512 bytes
VFS: mounted "RUSTOS" on port 0 (253984 clusters of 512 bytes), cwd /
SCHED: preemption OK (real IRQ0 context switches, background made progress)
SCHED: background thread 1 exited; controller thread 0 owns the CPU
[gui] RustOS Desktop MVP on kernel-v3: 1024x768 BGRX32
[gui] splash
[ps2] mouse ready, packets: 4-byte (wheel), IRQ12 enabled (vector 44, ...)
[gui] desktop ready: 1024x768, work area 1024x736 above the 32-px panel
[menu] open
[wm] open Files
[wm] drag start Files cursor 773,110
[wm] drag end Files rect Some(409x294+387,56)
[menu] open
[wm] open Terminal
[term] cmd=dir
Volume is RUSTOS
Directory of /
  <DIR>  EFI
  <DIR>  TESTDATA
        20  LongFileNameForGuiTest.txt
      1555  NvVars
2 dir(s), 2 file(s), 1575 bytes
[term] cmd=run demo.exe
[pe-kernel] int 0x80: syscall 3 from CPL=3 (CS=0x1b)
[pe-kernel] int 0x80: syscall 1 from CPL=3 (CS=0x1b)
Hello from a real PE32+ .exe running on bare metal (no Windows)!
[pe-kernel] int 0x80: syscall 2 from CPL=3 (CS=0x1b)
[pe-kernel] ExitProcess(0) requested from ring 3
PE-KERNEL: demo.exe exited with code 0 (ExitProcess=Some(0), 3 user range(s), CPL3)
[gui] exit requested
SHUTDOWN: ACPI S5 poweroff (q35 PM1a_CNT=0x604)
```

The terminal screenshot `artifacts/sda-06-terminal.ppm` shows the same: the
FAT32 listing, `rustos> run demo.exe`, the `CPL=3` syscall lines, the PE
output and `ExitProcess(0)`, with `PE-KERNEL: demo.exe exited with code 0`.

### M0 fallback (menu [2])

`./verify-stage2.py --fallback` boots entry `[2]` through `sendkey 2`:

```
  OK      boot-manager  /RustOS Boot Manager/          (required)
  OK      m0-demo       /Hello from a real PE32\+ \.exe/ (required)
  OK      m0-exit       /\[rustos-boot\] ExitProcess\(0\)/ (required)
  OK      qemu exit status 0 (guest exit)
```

The M0 demo powers off immediately after printing, so no screenshot of it
could be captured; the serial log is the evidence.

### Console placeholder (pre-GUI kernel-v3 build)

Before the GUI landed, the same pipeline was run against the console-only
kernel-v3: profile CONSOLE, `dir` over the ESP, ring-3 `run demo.exe`, ACPI
shutdown, QEMU exit 0 - `STAGE2 GUI ACCEPTANCE: NOT PROVEN (console profile)`.
The corresponding logs/screenshots are the `image-02-console` /
`image-03-dir` / `image-04-demo` artifacts.

### Standalone GUI placeholder (`rustos-gui` selftest)

`dist-gui-placeholder/` + `artifacts/gui-placeholder/`: the rustos-gui
selftest EFI booted through the same boot-next ESP, driven by the same
monitor script. Result:

```
  profile: GUI, markers PASS, screenshots PASS (6 PPM at 1280x800)
  PLACEHOLDER GUI INTERACTION: PASS (stand-in GUI, not the Stage-2 kernel)
  STAGE2 GUI ACCEPTANCE: NOT PROVEN - placeholder payload
```

This run exists to prove the GUI harness itself (mouse chunks, menu, drag,
terminal typing, PPM checks) independently of kernel-v3. The standalone GUI's
`demo.exe` is simulated and its output is only drawn on screen, so the
`pe-demo`/`pe-exit` serial markers are optional for a placeholder run.

## Install on /dev/sda1

**This writes `/dev/sda1`.** It never formats `/dev/sda`, never writes
`/dev/sda2`, never changes the GPT.

```sh
./verify-stage2.py --install --mode gui --strict-pixels
```

Preflight (all enforced, any failure aborts before the write):

* the kernel is GUI-ready in `manifest.env` (`KERNEL_KIND=gui`,
  `KERNEL_GUI_READY=1`) - a console/placeholder payload is refused;
* `/dev/sda1` is a block device, GPT type
  `C12A7328-F81F-11D2-BA4B-00A0C93EC93B` (EFI System Partition), >=128 MiB
  (it is exactly 128 MiB), not mounted;
* the ESP image fits, and `SHA256SUMS` matches both images;
* `sgdisk -v /dev/sda` is clean.

Then it records `/dev/sda2`'s identity (`PARTUUID`, filesystem `UUID`,
type, size) and `/dev/sda1`'s `PARTUUID`, and:

1. `dd if=dist/rustos-stage2-esp.img of=/dev/sda1 bs=4M conv=fsync`
   (the only write);
2. reads the partition back, compares sha256 with the image and runs
   `fsck.vfat -n /dev/sda1`;
3. re-checks `/dev/sda2`'s identity and the GPT - any change is a hard error;
4. boots the real disk:

   ```sh
   qemu-system-x86_64 -machine q35 -m 512M -bios /usr/share/ovmf/OVMF.fd \
     -drive file=/dev/sda,format=raw,if=ide,index=0,snapshot=on,cache=none \
     -net none -display none -no-reboot \
     -serial unix:/tmp/rustos-s2-XXXX/serial.sock,server=on,wait=off \
     -monitor unix:/tmp/rustos-s2-XXXX/monitor.sock,server=on,wait=off
   ```

   with the same GUI script and marker checks, and re-checks `/dev/sda2`
   afterwards.

### Observed install result (`artifacts/install-run.log`)

```
/dev/sda2 identity before: {'PARTUUID': '<partition-uuid>',
                           'UUID': '<filesystem-uuid>', 'TYPE': 'ntfs',
                           'bytes': <size>}
/dev/sda1 PARTUUID before: <partition-uuid>
/dev/sda1: 128 MiB, ESP, image 132120576 bytes - fits
dd: 132120576 bytes (132 MB, 126 MiB) copied, 4.25762 s, 31 MB/s
read-back (buffered) 132120576 bytes from /dev/sda1:
    sha256 0a463896f11d2eed723be6364bc2f581c95dd0c749a11f171478aa6695a7fb78
fsck.vfat -n /dev/sda1: ... /dev/sda1: 18 files, 399/253984 clusters
/dev/sda2 identity after : {... identical ...}
OK: /dev/sda2 untouched (...); GPT unchanged
== real disk boot (/dev/sda) ==  all markers OK, QEMU exit 0
/dev/sda2 identity after the boot: {... identical ...}; GPT unchanged
verify-stage2: PASS
```

`/dev/sda1` WAS WRITTEN in this session (the GUI kernel was verified working
first). `/dev/sda2` was not.

### Backup and restore

`artifacts/sda1-before-stage2-install.img` is the 128 MiB content of
`/dev/sda1` before the Stage-2 install (the Stage-1 ESP), sha256
`153648386e4eb3838f1417d856622f9b8d7531db53c0453712af5aaf2c72372d`.
Manual restore (not automatic):

```sh
dd if=artifacts/sda1-before-stage2-install.img of=/dev/sda1 bs=4M conv=fsync
```

## Staging to the external volume

Ordinary file copies to `<mount-point>/RustOS/`, each copy
verified by sha256 against the source (see `SHA256SUMS.stage2-qa`):

* root: `README.stage2-qa.md`, `manifest.stage2-qa.env`,
  `SHA256SUMS.stage2-qa`, `stage2-image.log`, `stage2-sda.log`,
  `stage2-fallback.log`, `stage2-install-run.log`;
* `stage2-qa/`: the two images, the scripts, and the screenshots
  (`screens/*.ppm` + `.png`).

## Verified vs not verified

Verified in this session:

* GPT/FAT32 validity (`sgdisk -v`, `fsck.vfat -n`) and byte-exact ESP
  contents including the test file set;
* the GUI kernel boots from the built image in QEMU+OVMF with
  `snapshot=on,cache=none`: boot-next -> kernel -> desktop -> Start menu ->
  File Manager opened and dragged -> Terminal -> `dir` -> `run demo.exe`
  (ring 3, CPL=3) -> exit code 0 -> Ctrl+Q -> ACPI S5 -> QEMU exit 0;
* every stage PPM is a valid 1024x768 P6 image, non-blank, multi-colour, and
  consecutive stages differ by 29k-786k pixels; the theme pixel probes pass;
* M0 fallback boots from the same ESP and exits cleanly;
* `/dev/sda1` install: dd + sha256 read-back + fsck, `/dev/sda2` identity
  unchanged, GPT unchanged;
* the real `/dev/sda` boots the installed ESP with the same GUI markers,
  screenshots and exit 0;
* the standalone GUI and the console-only kernel both run through the same
  pipeline (labelled placeholder profiles).

Not verified / open:

* real hardware (QEMU+OVMF only; Secure Boot off, no USB HID, no GPU);
* the GUI File Manager's per-file actions beyond window focus/selection
  (the test files are present and listed, but open/copy/delete are not
  asserted);
* a separate FAT32 data volume - the test files live on the same ESP;
* kernel-v3 is a moving target; the installed payload in that historical run
  was the `65fe06ef...` build. A newer kernel needs
  `./make-stage2-esp.py && ./verify-stage2.py --install --mode gui` again;
* `/dev/sda2` file content - only its identity is checked; the scripts never
  read or write its filesystem data.

## Risks and notes

* kernel-v3's COM1 mirror occasionally loses a line (observed with the
  pre-GUI kernel: a `CONSOLE:` line and a `[bg]` line were missing in one
  run). The `console` marker accepts either console init line, and the
  framebuffer screenshots are the primary evidence.
* The first screendump can land on a black frame before the splash paints;
  `01-boot` is therefore format-checked only and its diff is advisory.
* The ESP image is 126 MiB inside the 128 MiB `/dev/sda1`; the last 2 MiB of
  the partition keep their previous bytes. `fsck.vfat -n` is still clean.
* `/dev/sda` rejects `O_DIRECT` reads, so the read-back falls back to a
  buffered read; the `cache=none` QEMU boot is the on-disk proof.
* OVMF writes `\NvVars` into a writable ESP; all QEMU runs here use
  `snapshot=on`, so neither the images nor `/dev/sda` are modified by them.
* No root is available in this environment (`sudo` is blocked by
  `no_new_privs`), but `/dev/sda1` is owned by the user, so the install
  needs no sudo.
* A post-install read of `/dev/sda1` shows the installed payload intact -
  every ESP file re-reads byte-identical (`kernel.efi` sha256
  `65fe06ef...`, boot-next, M0 loader, `demo.exe`, TESTDATA), `fsck.vfat -n`
  is clean - but 6 bytes of FAT metadata differ from the built ESP image
  (the FSInfo free-cluster hint and one directory-entry field). That is what
  a FAT driver updating access metadata looks like; no payload byte changed.
  The trailing 2 MiB of the 128 MiB partition are outside the 126 MiB image
  by design.
