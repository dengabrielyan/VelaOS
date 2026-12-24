## Summary

<!-- Briefly describe what this pull request changes and why it is needed. -->

## Touched Subsystems

<!-- Check all areas modified in this PR. -->

- [ ] `gui/` (compositor, window manager, themes, built-in apps)
- [ ] `kernel-v3/` / `boot-next/` / `rustos-boot/` / `cpu/`
- [ ] `drivers/` / `virtio-input/` / `usb/` / `audio/` / `capture/`
- [ ] `net-device/` / `net-stack/` / `web-client/` / `browser/`
- [ ] `storage/` / `vfs/` / `home-fs/` / `exchange/`
- [ ] `process-vm/` / `elf-user/` / `user-abi/` / `userland/` / `ramfs/`
- [ ] Documentation / tooling

## Verification

<!-- List the exact commands you ran and their results (or note any environment limitation). -->

- [ ] Host tests executed (e.g. `cargo test --manifest-path gui/Cargo.toml --all-targets --offline`)
- [ ] UEFI build / QEMU smoke checked (if applicable: `./tools/rebuild-rustos.sh --quick` / `--qemu`)
- [ ] `./tools/check-public-release.sh` passes with a clean working tree
- [ ] No generated build artifacts, disk images, QA harnesses, internal reports, secrets or local paths included

## Limitations & Follow-up

<!-- Note any known limitations, trade-offs or follow-up tasks. -->

## DCO & License Checklist

- [ ] Every commit includes a `Signed-off-by:` line (`git commit -s`) certifying DCO 1.1
- [ ] Contribution is original or properly attributed and licensed under **GPL-3.0-only** (`CONTRIBUTING.md`)
- [ ] New `.rs` files start with `// SPDX-License-Identifier: GPL-3.0-only`
