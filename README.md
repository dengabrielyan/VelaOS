<p align="center">
  <img src="docs/assets/banner.jpg" alt="VelaOS — From-Scratch x86-64 Operating System in Rust" width="100%" />
</p>

<h1 align="center">VelaOS</h1>

<p align="center">
  <strong>An independent, from-scratch x86-64 operating system written in Rust.</strong><br />
  UEFI boot chain · Preemptive kernel &amp; SMP · RAM-composited Tide desktop · Networking, storage &amp; Ring-3 groundwork.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-0e639c?style=flat-square" alt="License: GPL-3.0-only" /></a>
  <img src="https://img.shields.io/badge/arch-x86__64%20UEFI-111a24?style=flat-square&logo=rust&logoColor=white" alt="Architecture: x86_64 UEFI" />
  <img src="https://img.shields.io/badge/rust-no__std%20core-b7410e?style=flat-square&logo=rust&logoColor=white" alt="Rust no_std" />
  <img src="https://img.shields.io/badge/status-early%20prototype-2b98d1?style=flat-square" alt="Status: Early Prototype" />
  <a href="CONTRIBUTING.md"><img src="https://img.shields.io/badge/DCO-Signed--off--by-157347?style=flat-square" alt="DCO Signed-off-by" /></a>
</p>

<p align="center">
  <strong>English</strong> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <a href="#visual-showcase">Showcase</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#what-is-implemented">Capabilities</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#repository-layout">Repository Map</a> ·
  <a href="#roadmap--limitations">Roadmap</a> ·
  <a href="#contributing--security">Contributing</a>
</p>

---

**VelaOS** is an independent, from-scratch **x86-64** operating system written in **Rust**. It boots directly through **UEFI**, runs its own kernel, memory manager and scheduler, and ships with a custom dirty-rectangle compositor, the **Tide** desktop shell, built-in applications, filesystem models, a TCP/IP + HTTPS networking stack, and reproducible QEMU/OVMF QA tooling.

> [!NOTE]
> **Early prototype & naming.** VelaOS is an active research and systems-engineering project, not a daily-driver operating system. Kernel interfaces, on-disk layouts and build outputs evolve rapidly, with no stability or security guarantees. Internal packages retain `rustos-*` crate names and selected `RustOS` labels for continuity; **VelaOS** is the public project and repository name.

---

## Visual Showcase

<p align="center">
  <img src="docs/assets/desktop-tide.jpg" alt="VelaOS Tide Desktop — Files and Terminal" width="96%" />
  <br />
  <sub><em>Tide Desktop visual preview — pastel dawn backdrop, dark shell panel, Files explorer and Terminal (<code>rustos&gt;</code>).</em></sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/assets/apps-showcase.jpg" alt="VelaOS Built-in Applications — Task Manager, Notes Editor and System Properties" width="100%" />
      <br />
      <strong>Native Workspace Apps</strong><br />
      <sub>Task Manager telemetry cards, Notes Editor and live System Properties sharing unified 16 px window geometry.</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/assets/high-contrast-preview.svg" alt="VelaOS High Contrast Mode — WCAG AAA Accessibility Preview" width="100%" />
      <br />
      <strong>High Contrast Accessibility Mode</strong><br />
      <sub>WCAG 2.1 AAA palette (≥ 7.80:1 contrast), 2 px borders, 3 px keyboard focus frames and honest unavailable states.</sub>
    </td>
  </tr>
</table>

<sub><em>Note: Images above illustrate the Tide desktop design language and High Contrast palette tokens. Boot the live interactive desktop in QEMU/OVMF with <code>./vm/run-rustos-vm.sh image</code>.</em></sub>

---

## Architecture

```mermaid
flowchart TB
    subgraph Boot["UEFI Boot Chain"]
        BN["boot-next / rustos-boot"] --> KV3["kernel-v3 (Unified UEFI Kernel)"]
    end

    subgraph Core["Kernel & CPU Foundation"]
        KV3 --> MM["kernel-v3/memory-core · 4-Level Paging (NX / W^X) · Frame & Heap Allocators"]
        KV3 --> CPU["cpu · GDT / TSS / IDT · PIC / PIT · SMP AP Bring-up"]
        KV3 --> VM["process-vm · elf-user (ELF64) · user-abi / userland · ramfs"]
    end

    subgraph Subsystems["Drivers, Storage & Networking"]
        DRV["drivers · PS/2 · virtio-input · USB xHCI · Intel HDA"]
        STG["storage · AHCI/SATA · FAT32 (RO) · home.img · exchange.img"]
        NET["net-device (e1000) · net-stack (ARP/IPv4/DHCP/DNS/TCP) · web-client (HTTPS)"]
    end

    subgraph Desktop["Tide GUI & Built-in Apps (gui / browser)"]
        COMP["RAM Backbuffer Compositor · Dirty Rects · Design Tokens & High Contrast"]
        WM["Window Manager · Panel · Start Launcher · Tray Popover"]
        APPS["Terminal · Files · Editor · Settings · Tasks · Devices · Properties · Exchange · Vela Browser"]
        COMP --> WM --> APPS
    end

    Core --> Subsystems
    Subsystems --> Desktop
```

See [`SYSCALL-ARCH.md`](SYSCALL-ARCH.md) for the neutral syscall/VM design notes.

---

## What Is Implemented

| Subsystem | Highlights |
| :--- | :--- |
| **UEFI Boot Chain** | Rust boot manager (`boot-next`), unified UEFI kernel (`kernel-v3`), fallback/reboot/shutdown paths and automated ESP/disk image packing. |
| **Kernel Foundation** | Exit from UEFI Boot Services, firmware memory-map parsing, frame allocator & heap, 4-level paging with NX/W^X flags, GDT/TSS/IDT, exception handling, PIC/PIT and preemptive BSP threads. |
| **SMP Bring-up** | ACPI/MADT discovery, xAPIC/x2APIC abstractions, low-memory AP trampoline (real → protected → long mode), per-AP GDT/TSS/IDT/stacks, INIT/SIPI startup, IPI wakeups and bounded AP work queues. Verified under QEMU/KVM with `-smp 2` and `-smp 4`. |
| **Ring 3 & ELF64 Groundwork** | User/supervisor page isolation, guard pages, `int 0x80` entry, syscall dispatcher, reserve/commit/decommit/release VMA layer (`process-vm`) and static ELF64 `ET_EXEC`/`ET_DYN` validation & loading (`elf-user`). |
| **Tide Desktop & Accessibility** | Integer RAM backbuffer compositor with dirty rectangles, window manager (focus, z-order, drag, resize, minimize/maximize/close), Dark / Light / **High Contrast (WCAG AAA)** themes, unified spacing/radius/focus tokens, panel, Start launcher, tray popover, context menus, and `800×600` / `1280×800` / `1600×900` / `1920×1080` modes via Bochs VBE. |
| **Built-in Applications** | **Terminal**, **Files**, **Notes Editor**, **System Settings**, **Device Registry**, **System Properties**, **Task Manager**, **Exchange**, **Viewer**, **About / Clock** and **Vela Browser** (lightweight structured HTML/HTTPS reader). |
| **Input & Devices** | PS/2 keyboard & mouse (IRQ12), `virtio-tablet` absolute pointer, USB xHCI HID keyboard/mouse paths and bounded input channels. |
| **Storage & Transfer** | AHCI/SATA block access, read-only boot FAT32, persistent `home.img` (128 objects / 48 KiB data limit) and a 32 MiB `exchange.img` transfer volume with CRC32 checkpointing and SHA-256 host import. |
| **Networking** | `e1000` Ethernet, ARP, IPv4, DHCP, DNS, UDP, ICMP echo, TCP, HTTP/1.1 client and HTTPS via `rustls` / WebPKI, with downloads saved to Exchange. |
| **Audio, Capture & Wi-Fi** | Intel HDA output and virtual/selftest capture paths; experimental UVC camera integration; Wi-Fi is an explicitly labelled virtual model/selftest (not a native radio driver). |
| **Limited PE32+ Layer** | Educational x86-64 PE32+ loader and small Win32 console subset running compact Ring-3 fixtures (`demo.exe`, `native.exe`, `handles.exe`, `clock.exe`). Full Windows/Win32k/WoW64 apps and installers are out of scope. |
| **Tooling & QA** | Sequential host-test suites, reproducible UEFI image packing, headless SMP QEMU smoke scripts, artifact/hash verification and single-entry `tools/rebuild-rustos.sh`. |

---

## Quick Start

### Prerequisites

- **Linux x86-64 host** with Bash and standard GNU utilities
- **Stable Rust** (verified with Rust `1.98.1`) and `rustup` with the UEFI target:
  ```sh
  rustup target add x86_64-unknown-uefi
  ```
- `git`, `python3`, `qemu-system-x86_64`, OVMF firmware (e.g. `/usr/share/ovmf/OVMF.fd`), and KVM (recommended) or `tcg`
- Optional: `sgdisk`, `dosfstools` (`fsck.vfat`) and `shellcheck` for QA scripts

### Build, Verify & Boot

Run commands from the repository root. The canonical pipeline enforces sequential compilation (`CARGO_BUILD_JOBS=2`, `nice -n 10`), checks free RAM, and prevents overlapping builds or QEMU runs.

```sh
# 1. Build kernel-v3 UEFI binary & repack official disk images
./tools/rebuild-rustos.sh --quick

# 2. Boot the interactive Tide desktop in QEMU/OVMF
./vm/run-rustos-vm.sh image
```

> [!TIP]
> Running without KVM or on a headless machine? Pass `RUSTOS_ACCEL=tcg` or `--headless` to `./vm/run-rustos-vm.sh`. See [`vm/README.md`](vm/README.md) for display resolution, pointer and persistent-disk flags.

<details>
<summary><strong>Offline Cargo cache warmup &amp; direct UEFI build</strong></summary>

The first build needs crates.io access to populate the local Cargo cache. Warm the cache once so `--offline` pipeline runs work reproducibly:

```sh
cargo fetch --manifest-path kernel-v3/Cargo.toml

# To run all host test suites offline as well:
for manifest in $(find . -name Cargo.toml -not -path '*/target/*' | sort); do
  cargo fetch --manifest-path "$manifest" || exit 1
done
```

Direct UEFI compilation without the wrapper script:

```sh
cd kernel-v3
rustup target add x86_64-unknown-uefi
CARGO_BUILD_JOBS=2 nice -n 10 cargo build --release \
  --target x86_64-unknown-uefi --features uefi,gui
```

Output binary: `kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi`.
`./tools/rebuild-rustos.sh --quick` builds from `kernel-v3/` (using its `getrandom` custom-backend config), copies to `kernel-v3/build/kernel-v3-gui.efi`, repacks `dist/` and verifies hashes and the embedded EFI.

</details>

<details>
<summary><strong>Full QA pipeline &amp; individual host test suites</strong></summary>

```sh
./tools/rebuild-rustos.sh --tests   # sequential host test suites
./tools/rebuild-rustos.sh --qemu    # headless SMP QEMU smoke run
./tools/rebuild-rustos.sh --full    # tests -> build/pack -> QEMU
./tools/check-rustos-artifacts.sh   # verify hashes, manifest & embedded EFI

# Custom QEMU smoke options:
./tools/rebuild-rustos.sh --qemu --smp 4 --net e1000 --timeout 30
./tools/rebuild-rustos.sh --qemu --accel tcg
```

Individual crate suites:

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

</details>

---

## Repository Layout

| Area | Directories | Responsibility |
| :--- | :--- | :--- |
| **Kernel & Boot** | `kernel-v3/`, `boot-next/`, `rustos-boot/`, `fixtures/` | Main unified UEFI kernel, boot manager, fallback loader and test payloads |
| **CPU & Memory** | `cpu/`, `process-vm/`, `elf-user/`, `user-abi/`, `userland/`, `ramfs/` | GDT/TSS/IDT, paging, SMP foundation, Ring-3, ELF64 loader, userland ABI and RW RAM filesystem |
| **Desktop & UI** | `gui/`, `console/`, `type/`, `viewer/`, `text-editor/`, `clipboard/` | Compositor, window manager, Tide & High Contrast themes, fonts, widgets |
| **Drivers & Hardware** | `drivers/`, `virtio-input/`, `usb/`, `audio/`, `capture/`, `wifi/` | Driver registry, bounded input queues, HID, HDA, capture and virtual Wi-Fi |
| **Networking & Web** | `net-device/`, `net-stack/`, `web-client/`, `browser/` | `e1000` NIC, TCP/IP stack, HTTP/HTTPS client and Vela structured browser |
| **Storage & Exchange** | `storage/`, `vfs/`, `home-fs/`, `data-disk/`, `exchange/` | AHCI/SATA, FAT32 reader, persistent Home tree and host-transfer volume |
| **PE32+ Experiments** | `pe-kernel/`, `pe-loader/`, `win-runtime/`, `win-gui/` | Secondary Ring-3 PE32+ / Win32 console compatibility experiments |
| **Tools & VM** | `tools/`, `vm/`, `dist/` | Build pipeline, image packing, QEMU launcher and generated image output |

Each subproject contains its own `README.md` with crate-specific commands and notes.

---

## Roadmap & Limitations

VelaOS is actively moving toward a clean, native Rust OS architecture:

- [ ] **Higher-half kernel** and full virtual address-space separation
- [ ] **True per-CPU SMP scheduler** for kernel and user threads
- [ ] **Native ELF64 userland** with isolated services and stable syscall ABI ([`SYSCALL-ARCH.md`](SYSCALL-ARCH.md))
- [ ] **Userspace GUI, networking & browser services** decoupled from Ring 0
- [ ] **Journaled read-write filesystem**, block cache and complete VFS handle layer
- [ ] **Broader physical hardware verification** beyond QEMU/OVMF/KVM

> [!IMPORTANT]
> **What VelaOS is not (yet):** It does not provide demand paging, copy-on-write, full POSIX/NT process semantics, hardware-accelerated GPU graphics, native Wi-Fi/webcam/printer drivers, Wine/Windows compatibility, or a Chromium/JavaScript browser engine. Confirmed results are from QEMU/OVMF/KVM unless a subproject specifies otherwise.

---

## Contributing & Security

Contributions are welcome! Please read [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening an issue or pull request.

- Every commit **must** include a `Signed-off-by` line (`git commit -s`) certifying the DCO 1.1 and agreeing to **GPL-3.0-only** licensing (inbound = outbound).
- Keep PRs focused, `no_std`-aware and free of secrets, personal data, disk images or third-party binaries.
- **Clean public tree rule:** GitHub receives only source, tests, docs and build tooling. Generated images, `target/`, `dist/`, logs, QA suites, internal reports and legacy prototypes must never be committed. Run `./tools/check-public-release.sh` before every push and enable the hook with `git config core.hooksPath .githooks`.
- Report security vulnerabilities privately following [`SECURITY.md`](SECURITY.md) rather than opening a public issue.

---

## Author & License

- **Founder & Lead Maintainer:** Danya Gabrielyan (Daniel Gabrielyan) — [@dengabrielyan](https://github.com/dengabrielyan)
- **Repository:** [github.com/dengabrielyan/VelaOS](https://github.com/dengabrielyan/VelaOS)
- **License:** GNU General Public License, version 3 only ([`GPL-3.0-only`](LICENSE))

```text
Copyright (c) 2026 Danya Gabrielyan
```

First-party source code, documentation and visual assets are licensed under `GPL-3.0-only` unless a file or subproject states otherwise. Third-party dependencies, fonts and icons retain their respective licenses. Distributed **without any warranty**, including without implied warranties of merchantability or fitness for a particular purpose.
