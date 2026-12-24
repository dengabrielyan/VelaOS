# VelaOS build and image tools

The public repository contains only the tools needed to build, package and
verify VelaOS. Internal QA suites and legacy prototype scripts are kept out of
the public tree.

## Files

| File | Purpose |
|---|---|
| `rebuild-rustos.sh` | Sequential build and verification pipeline: host tests, UEFI EFI build, image repack and one headless QEMU smoke. |
| `make-image.py` | Assembles the official 128 MiB GPT disk image and FAT32 ESP from the built kernel, boot manager and M0 fallback. |
| `check-rustos-artifacts.sh` | Checks `manifest.env`, `SHA256SUMS`, target/build storage and the embedded `EFI/RustOS/kernel.efi` bytes. |
| `rustos_resource_guard.py` | Optional host-side guard that limits concurrent compiler/QEMU resource use during development. |

`kernel-v3/tools/mkdisk.py` remains available for smaller local kernel test
images. It is separate from the official `dist/` image produced by
`make-image.py`.

## Build pipeline

From the repository root:

```sh
./tools/rebuild-rustos.sh --quick   # UEFI release build + dist/ image
./tools/rebuild-rustos.sh --tests   # sequential host test suites
./tools/rebuild-rustos.sh --qemu    # one headless SMP QEMU smoke
./tools/rebuild-rustos.sh --full    # tests -> build/pack -> QEMU
./tools/check-rustos-artifacts.sh   # verify consistency of generated images
```

The build produces ignored files under `dist/`:

- `rustos-stage2.img` — 128 MiB GPT disk image with the FAT32 ESP
- `rustos-stage2-esp.img` — bare ESP image for packet/disk installation
- `manifest.env` and `SHA256SUMS`

## Public-release rule

Before committing or pushing, run:

```sh
./tools/check-public-release.sh
```

Generated images, compiler targets, screenshots, logs, private notes, local
QA harnesses and experimental prototypes must remain outside Git. See
`CONTRIBUTING.md` for the full clean-tree policy.
