# VelaOS

**VelaOS** is an independent, from-scratch x86-64 operating system written
in Rust. It boots through UEFI, runs its own kernel and scheduler, and includes
its own windowing system, desktop shell, services, filesystem models,
networking stack and development tools.

The source code still uses `rustos-*` package names and some `RustOS` labels
for historical continuity. **VelaOS** is the public project and repository
name.

> **Project status: early prototype.** VelaOS is a research and development
> project, not a production or daily-driver operating system. APIs, on-disk
> formats, kernel interfaces and build outputs may change without notice.
> There are no security or stability guarantees.

## What is implemented

The working codebase currently contains:

- **UEFI boot chain** — a Rust boot manager (`boot-next`), a unified
  UEFI kernel (`kernel-v3`), fallback/reboot/shutdown paths, and image
  assembly scripts for an ESP/disk image.
- **Kernel foundation** — exit from UEFI Boot Services, firmware memory-map
  parsing, a frame allocator, a heap, 4-level page tables with an identity
  mapping, NX/W^X-aware page flags, GDT/TSS/IDT, exception handling, legacy
  PIC/PIT, and preemptive kernel threads on the bootstrap processor.
- **SMP bring-up** — ACPI/MADT discovery, xAPIC/x2APIC abstractions, a
  low-memory real-mode/protected/long-mode AP trampoline, per-AP
  GDT/TSS/IDT/stacks, INIT/SIPI startup, IPI wakeups and bounded AP work
  queues. QEMU/KVM smoke runs have reached `-smp 2` and `-smp 4` with AP
  online/probe counters and the desktop ready. Full per-CPU production
  scheduling is still under development.
- **Ring 3 and process memory groundwork** — user/supervisor page isolation,
  guard pages, `int 0x80` entry, a small syscall dispatcher, and a
  reserve/commit/decommit/release VMA layer (`process-vm`). The repository is
  moving toward its own ELF64 userland; the `elf-user` crate validates and
  loads static ELF64 `ET_EXEC`/`ET_DYN` user images with W^X segments, BSS
  zeroing and a guarded user stack. Kernel process integration is the next
  step.
- **Desktop and GUI** — an own compositor with a RAM backbuffer and dirty
  rectangles, a window manager (focus, z-order, drag, resize, minimize,
  maximize, close), the **Tide** desktop theme, panel, Start launcher, tray
  popover, context menus, and built-in applications: Terminal, Files, Editor,
  Settings, Task Manager, Exchange, Viewer, About/Clock and a WinApp host
  window. Display modes `1280x800`, `1600x900` and `1920x1080` can be requested
  through Bochs VBE in the emulated environment.
- **Input** — PS/2 keyboard and PS/2 mouse (IRQ12), virtio-tablet absolute
  pointer, and USB xHCI HID keyboard/mouse paths. Bounded input channels and
  AP input-worker modules are present; hardware coverage still depends on the
  specific device and needs wider testing.
- **Storage** — AHCI/SATA block access, FAT32 read support, a small persistent
  `home.img` tree (128 objects / 48 KiB data limit) and a 32 MiB `exchange.img`
  transfer volume with CRC32/checkpointing and SHA-256 host import. The boot
  FAT32 volume is read-only; general journaled writable filesystems are not yet
  implemented.
- **Networking and browser** — e1000 Ethernet, ARP, IPv4, DHCP, DNS, UDP,
  ICMP echo, TCP, an HTTP/1.1 client and HTTPS via `rustls`/WebPKI. A
  lightweight HTML-to-structured-text browser, **Vela Browser** (developed in
  its own repository), renders headings, paragraphs,
  links, lists, tables, entities and safe text, with downloads saved into
  Exchange. It is not Chromium-compatible: there is no JavaScript, CSS layout,
  DOM scripting, WebGL or media engine.
- **Audio, capture, USB and Wi-Fi status** — Intel HDA output support and
  virtual/selftest capture paths exist. UVC/USB-camera integration is
  experimental. Wi-Fi is currently a clearly labelled virtual model/selftest,
  not a native radio driver. Physical hardware verification is still pending.
- **Limited PE32+ compatibility** — an educational/secondary PE32+ x86-64
  loader and a small Win32-compatible subset can run small console fixtures in
  Ring 3. Mass-market Windows applications, installers, services, the registry,
  COM, Win32k/USER32/GDI compatibility and 32-bit WoW64 are not supported.
  `ChromeSetup.exe` and similar installers are explicitly outside the current
  scope.
- **Tooling and verification** — sequential host-test suites, UEFI image assembly,
  headless QEMU smoke scripts, artifact/hash checks and a single
  `tools/rebuild-rustos.sh` entry point.

### Current limitations

VelaOS does **not** yet provide:

- a complete SMP scheduler for arbitrary user threads/processes;
- general process isolation, demand paging, copy-on-write or a full POSIX/NT
  process model;
- a journaled read-write filesystem, block cache or complete VFS handle API;
- a production display/GPU stack, accelerated graphics or hardware audio;
- native drivers for arbitrary Wi-Fi chipsets, webcams, USB audio or printers;
- a full Windows/NT kernel, Wine compatibility or modern browser engine;
- verification on general physical hardware. Confirmed results are from
  QEMU/OVMF/KVM runs unless a subproject says otherwise.

The current direction is the project's own clean Rust OS architecture:
higher-half kernel work, a real SMP scheduler, ELF64 user programs, service
isolation and moving the GUI/network/browser services out of Ring 0 over time.
See [`SYSCALL-ARCH.md`](SYSCALL-ARCH.md) for the neutral syscall/VM design
notes.

## Repository layout

| Path | Purpose |
|---|---|
| `kernel-v3/` | Main unified UEFI kernel and desktop integration |
| `boot-next/`, `rustos-boot/`, `fixtures/` | Boot manager, M0 fallback loader and test payloads |
| `cpu/` | GDT/TSS/IDT, x86-64 helpers, scheduler and SMP foundation |
| `drivers/` | Driver contracts, registry and bounded input queues |
| `virtio-input/`, `usb/`, `net-device/`, `net-stack/` | Device drivers and network stack |
| `web-client/`, `browser/` | HTTP/HTTPS client and text-oriented HTML browser |
| `gui/` | Compositor, window manager, desktop shell, widgets and built-in apps |
| `storage/`, `vfs/`, `home-fs/`, `data-disk/`, `exchange/` | Storage, filesystem and exchange models |
| `process-vm/`, `elf-user/` | Process VM, VMA loader and ELF64 user-program foundation |
| `audio/`, `capture/`, `wifi/` | Audio, capture and Wi-Fi components/contracts |
| `pe-kernel/`, `pe-loader/`, `win-runtime/`, `win-gui/` | Secondary PE32+/Win32 demo compatibility layer |
| `tools/` | Build, image assembly (`make-image.py`), checks and disk helpers |
| `dist/` | Generated boot images (ignored by Git; created by `--quick`) |
| `vm/` | QEMU launcher, persistent-image helpers and exchange tools |

Each subproject contains its own README where applicable.

## Building

### Prerequisites

- Linux x86-64 host (the scripts use Bash and standard Linux utilities);
- stable Rust (verified with Rust 1.98.1) and `rustup`;
- the `x86_64-unknown-uefi` target:

  ```sh
  rustup target add x86_64-unknown-uefi
  ```

- `git`, `python3`, `qemu-system-x86_64`, OVMF firmware (for example
  `/usr/share/ovmf/OVMF.fd`), and KVM (recommended) or the `tcg` accelerator;
- optionally `sgdisk`, `fsck.vfat`/dosfs tools and `shellcheck` for tooling scripts.

The first build needs access to crates.io (or a populated Cargo cache) because
the HTTPS/client crates and test dependencies are normal Cargo dependencies.
The canonical pipeline uses `--offline` for repeatable local runs, so warm the
cache once for the crates you plan to build or test:

```sh
cargo fetch --manifest-path kernel-v3/Cargo.toml
# If you plan to use `--tests` on a fresh machine, warm the other manifests too:
for manifest in $(find . -name Cargo.toml -not -path '*/target/*' | sort); do
  cargo fetch --manifest-path "$manifest" || exit 1
done
```

If you prefer a direct build without the offline flag:

```sh
cd kernel-v3
rustup target add x86_64-unknown-uefi
CARGO_BUILD_JOBS=2 nice -n 10 cargo build --release \
  --target x86_64-unknown-uefi --features uefi,gui
```

The output EFI is
`kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi`.
`tools/rebuild-rustos.sh --quick` builds from the `kernel-v3` directory (where
the required `getrandom` custom-backend configuration is located), copies the
result to `kernel-v3/build/kernel-v3-gui.efi`, repacks the official images
under `dist/` and verifies their hashes and embedded kernel.

### Canonical build and verification pipeline

Run commands from the repository root. The pipeline enforces sequential
compilation (`CARGO_BUILD_JOBS=2`, `nice -n 10`), checks free memory and
refuses to run heavy phases when another compiler or RustOS QEMU is active.

```sh
./tools/rebuild-rustos.sh --quick   # UEFI build + repack official images
./tools/rebuild-rustos.sh --tests   # sequential host tests
./tools/rebuild-rustos.sh --qemu    # one headless SMP QEMU smoke
./tools/rebuild-rustos.sh --full    # tests -> build/pack -> QEMU
./tools/check-rustos-artifacts.sh   # verify hashes/manifest/embedded EFI
```

Useful QEMU options:

```sh
./tools/rebuild-rustos.sh --qemu --smp 4 --net e1000 --timeout 30
./tools/rebuild-rustos.sh --qemu --accel tcg    # if KVM is unavailable
```

Run only one heavy build and one RustOS QEMU instance at a time. Generated
targets, images, screenshots, logs and agent work notes are ignored by Git
through `.gitignore`; they must not be committed.

### Running the desktop VM

```sh
./vm/run-rustos-vm.sh image
```

The launcher uses `dist/rustos-stage2.img`, a temporary QEMU
snapshot for the boot disk and a persistent host data image for Home. For a
headless/serial run use `--headless`; force TCG with `RUSTOS_ACCEL=tcg`.
See [`vm/README.md`](vm/README.md) for pointer, display and persistent-image
options.

Small console PE fixtures (for example `demo.exe`, `native.exe`,
`handles.exe`, `clock.exe`) can be started from Terminal or Files inside the
desktop. They are limited to the implemented API subset. Large real-world
Windows executables are not expected to run.

## Testing

Host tests are run sequentially by the pipeline. Individual suites can also
be run from the repository root, for example:

```sh
cargo test --manifest-path cpu/Cargo.toml
cargo test --manifest-path drivers/Cargo.toml
cargo test --manifest-path net-stack/Cargo.toml
cargo test --manifest-path gui/Cargo.toml --all-targets
cargo test --manifest-path browser/Cargo.toml
cargo test --manifest-path web-client/Cargo.toml
cargo test --manifest-path kernel-v3/Cargo.toml --test paging
cargo test --manifest-path kernel-v3/Cargo.toml --test smp
```

Some QEMU acceptance scripts need an image built first and firmware paths
configured for your host. Always inspect the subproject README and run them
one at a time.

## Contributing and security

Contributions are welcome. Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before
opening an issue or pull request. Every commit needs a `Signed-off-by` line;
by submitting a contribution you certify its provenance and agree to license
it under GPL-3.0-only (inbound = outbound), while Danya Gabrielyan remains the
project's founder and lead maintainer. Never include secrets, private keys,
personal data or third-party binary installers in commits or issues.

**Public-release rule:** GitHub receives only a clean source tree. Do not push
generated images, `target/`, `dist/`, logs, internal QA harnesses, private
notes or experimental prototypes. Run `./tools/check-public-release.sh` before
every push and enable the checked-in hook with
`git config core.hooksPath .githooks`.

Please report potential vulnerabilities privately to the maintainer instead
of publishing exploit details in a public issue.

## Author & License

**Author and maintainer:** Danya Gabrielyan (Daniel Gabrielyan),
GitHub [@dengabrielyan](https://github.com/dengabrielyan)

**Official repository:**
<https://github.com/dengabrielyan/VelaOS>

**License:** GNU General Public License, version 3 only
(`GPL-3.0-only`). See [`LICENSE`](LICENSE) for the complete license text.

```text
Copyright (c) 2026 Danya Gabrielyan
```

First-party source code, documentation and assets are provided under
GPL-3.0-only unless a file or subproject states otherwise. Third-party
dependencies, fonts, icons and other assets retain their respective licenses;
see the relevant subproject or license files. This software is distributed
**without any warranty**, including without the implied warranties of
merchantability or fitness for a particular purpose. You may use, study,
modify and redistribute it under the terms of GPL-3.0-only; distribution of
modified versions must also comply with the license's source-code and notice
requirements.
