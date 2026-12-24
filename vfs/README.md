# RustOS VFS (`rustos-vfs`)

The RustOS virtual filesystem and path layer: a thin, read-only VFS over the
FAT32 volume mounted by [`rustos-storage`](../storage/README.md), plus the
path model and the shell helpers (`dir`, `cd`, `type`) that a future RustOS
command shell will use.

Stable Rust 1.98.1, `#![no_std]`, zero external crates. The library builds and
tests on the host; the self-test is a UEFI application for
`x86_64-unknown-uefi`. There is no kernel dependency: the shell helpers write
into any `core::fmt::Write` sink (COM1 serial, a `String` in tests, a GUI text
widget later).

## What it does

- **Path model** (`Path`): always-absolute canonical FAT-style paths. Input
  accepts `/` or `\`, repeated separators, empty components, `.` and `..`;
  `..` at the root stays at the root. Comparison is ASCII case-insensitive,
  matching FAT. Fixed limits, no allocation: 1024-byte path, 255-byte
  component, 32 components.
- **Errors** (`VfsError`): a neutral enum, not POSIX `errno` and not
  NTSTATUS; an ABI frontend maps it once at the syscall boundary (see
  [`SYSCALL-ARCH.md`](../SYSCALL-ARCH.md)).
- **VFS** (`Vfs<D: BlockDevice>`): owns a mounted `Fat32<D>` and the current
  working directory. Mount a bare volume/MBR/GPT disk, `chdir`, resolve
  relative paths, list directories with a callback, `stat`, read whole files,
  and open simple read-only file handles.
- **Shell helpers**: `cmd_dir`, `cmd_cd`, `cmd_type`, formatting
  human-readable output into a `core::fmt::Write` sink.

Read-only by construction: there is no write, create, delete, rename or
format operation.

## Layout

| Path | Contents |
| --- | --- |
| `src/lib.rs` | crate root and re-exports |
| `src/path.rs` | `Path`, `Components`, limits and normalization tests |
| `src/error.rs` | `VfsError` and the mapping from `FatError` |
| `src/vfs.rs` | `Vfs`, `Stat`, `DirEntryInfo`, `File` |
| `src/shell.rs` | `cmd_dir`, `cmd_cd`, `cmd_type`, `ShellError` |
| `tests/host.rs` | end-to-end host tests over a generated FAT32 image |
| `selftest/` | the UEFI application (`vfs-selftest.efi`) |
| `run.sh` | build everything, run host tests, boot QEMU + OVMF |

## API

### Paths

```rust
use rustos_vfs::path::Path;

let cwd = Path::parse("/EFI/RustOS").unwrap();
assert_eq!(cwd.as_str(), "/EFI/RustOS");

// FAT-style normalization: both separators, ".", "..", repeats.
assert_eq!(Path::parse("//EFI\\RustOS\\..\\DATA/").unwrap().as_str(), "/EFI/DATA");
assert_eq!(Path::resolve(&cwd, "..").unwrap().as_str(), "/EFI");
assert_eq!(Path::resolve(&cwd, "\\DATA").unwrap().as_str(), "/DATA");

// Case-insensitive equality (and a matching Hash).
assert_eq!(Path::parse("/EFI/RustOS"), Path::parse("/efi/rustos"));

for component in cwd.components() { /* "EFI", "RustOS" */ }
```

Limits: `MAX_PATH_BYTES = 1024`, `MAX_COMPONENT_BYTES = 255`,
`MAX_COMPONENTS = 32`. A drive prefix (`C:`) is rejected with
`VfsError::Unsupported` because a single volume is mounted; NUL and `:` inside
a component are `VfsError::InvalidPath`.

### Errors

```rust
pub enum VfsError {
    InvalidPath(&'static str),
    NameTooLong { len: usize, max: usize },
    PathTooDeep { depth: usize, max: usize },
    NotFound,
    NotADirectory,
    IsADirectory,
    BufferTooSmall { buffer: usize, needed: usize },
    Unsupported(&'static str),
    Storage(FatError),
}
```

`NotFound`, `NotADirectory`, `IsADirectory` and `BufferTooSmall` are lifted out
of the storage error; everything else stays available as `Storage(FatError)`
for diagnostics. `VfsError` implements `Display` and `core::error::Error`.

### VFS

```rust
use rustos_vfs::Vfs;

let mut vfs = Vfs::mount(device)?;          // or Vfs::mount_path(device, "EFI/RustOS")?
println!("volume {} at {}", vfs.volume_label(), vfs.cwd());

vfs.chdir("EFI/RustOS")?;
let resolved = vfs.resolve("..\\DATA")?;    // /EFI/DATA, no disk access

let stat = vfs.stat("HELLO.TXT")?;          // size, is_dir, first_cluster, attr
let size = vfs.file_size("HELLO.TXT")?;

vfs.list_dir("/", |entry| {                // name, size, is_dir, first_cluster
    println!("{} {}", entry.size, entry.name);
})?;

let mut buffer = [0u8; 4096];
let read = vfs.read_file("HELLO.TXT", &mut buffer)?;

let mut file = vfs.open("HELLO.TXT")?;      // read-only handle
let read = vfs.read(&mut file, &mut buffer)?;
```

`Vfs` owns the device; `into_inner()` gives it back. There is exactly one
mount per `Vfs` (no mount table yet).

### Shell

```rust
use rustos_vfs::shell::{cmd_cd, cmd_dir, cmd_type};

let mut out = String::new();
cmd_dir(&mut vfs, &["/"], &mut out)?;   // dir [path]
cmd_cd(&mut vfs, &["EFI"], &mut out)?;  // cd [path]; no args prints the cwd
cmd_type(&mut vfs, &["HELLO.TXT"], &mut out)?; // type <file>
```

`cmd_dir` prints a volume header, one line per entry and a summary:

```text
Volume is RUSTOSTEST
Directory of /EFI/RustOS

       634  kernel.efi
        27  HELLO.TXT
        89  README.TXT
        31  MixedCase.Txt

0 dir(s), 4 file(s), 781 bytes
```

`cmd_type` writes text files verbatim; non-UTF-8 files produce
`<binary file: N bytes not shown>`. It uses a 32 KiB stack buffer by default;
`cmd_type_with_buffer` takes a caller-provided one. `ShellError` distinguishes
a VFS failure from a failing output sink.

## Commands

```sh
# host unit + integration tests (no QEMU needed)
cargo test

# the library for the UEFI target
cargo check --target x86_64-unknown-uefi

# full end-to-end: test disk, host tests, UEFI self-test, QEMU
./run.sh
```

`cargo test` at the workspace root only tests this library (`default-members`
is the root package), so the UEFI-only self-test binary is never compiled for
the host.

## Results

`cargo test` (Rust 1.98.1):

```text
running 9 tests   (src/path.rs: normalization, cwd resolution, case folding,
                   parent/file_name, limits, malformed input)
test result: ok. 9 passed; 0 failed

running 8 tests   (tests/host.rs: mount, root/EFI listing, stat/read,
                   multi-cluster, zero-byte, buffer limits, cwd/.., open/read,
                   dir/cd/type output, malformed paths)
test result: ok. 8 passed; 0 failed
```

The generated test image is checked independently by `fsck.vfat -n`:

```text
fsck.fat 4.2 (2021-01-31)
build/test.img: 14 files, 159/128992 clusters
```

`./run.sh` (QEMU 10.2.1 + OVMF, QEMU exit status 0; OVMF ANSI escapes and CR
removed):

```text
BdsDxe: loading Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)
BdsDxe: starting Boot0002 "UEFI QEMU HARDDISK QM00001 " from PciRoot(0x0)/Pci(0x1F,0x2)/Sata(0x0,0xFFFF,0x0)

============================================================
  RustOS VFS self-test - FAT32 + paths + shell (read-only)
============================================================
UEFI: watchdog disabled (0x0)
UEFI: memory map 5472 bytes, 114 descriptor(s) of 48 bytes, version 1
UEFI: ExitBootServices succeeded (attempt 1)
PCI: 1 AHCI controller(s) found, 1 with a memory BAR
PCI: 00:1f.2 vendor 8086 device 2922 ABAR 0x81010000
PCI: command register 0x0007 (memory space + bus master)
AHCI: ABAR 0x81010000, CAP 0xc0141f05, VS 0x00010000, PI 0x0000003f
AHCI: port 0: PxSSTS 0x00000113 DET=3, SIG 0x00000101, PxCMD 0x00000006
AHCI: port 0: IDENTIFY: model "QEMU HARDDISK", 1032192 sectors x 512 bytes
VFS: port 0: mount failed: storage: no FAT32 volume found
AHCI: port 1: PxSSTS 0x00000113 DET=3, SIG 0x00000101, PxCMD 0x00000006
AHCI: port 1: IDENTIFY: model "QEMU HARDDISK", 131072 sectors x 512 bytes
VFS: port 1: found sentinel SENTINEL.TXT (28 bytes)
VFS: mounted "RUSTOSTEST", 128992 clusters of 512 bytes, cwd /
VFS: > dir /
Volume is RUSTOSTEST
Directory of /

        28  SENTINEL.TXT
  <DIR>  EFI
  <DIR>  DATA
        23  LongFileNameForLfnTest.txt
         0  EMPTY.BIN
     70000  BIG.BIN

2 dir(s), 4 file(s), 70051 bytes
VFS: > cd EFI/RustOS
VFS: cwd is now /EFI/RustOS
VFS: > dir
Volume is RUSTOSTEST
Directory of /EFI/RustOS

       634  kernel.efi
        27  HELLO.TXT
        89  README.TXT
        31  MixedCase.Txt

0 dir(s), 4 file(s), 781 bytes
VFS: > type HELLO.TXT
hello from the test volume
VFS: > cd ..
VFS: cwd is now /EFI
VFS: stat rustos/KERNEL.EFI -> 634 bytes, cluster 146
VFS: kernel.efi read OK: 634 bytes

VFS SELFTEST OK
ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)
```

Port 0 is the QEMU `vvfat` ESP: it is FAT16 at this size, so the FAT32 driver
rejects it and the self-test moves to port 1, the generated 64 MiB FAT32 test
disk. It is identified by `/SENTINEL.TXT` before anything is listed.

## QEMU disk setup

`run.sh` executes exactly:

```sh
qemu-system-x86_64 -machine q35 -m 256M \
  -bios /usr/share/ovmf/OVMF.fd \
  -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
  -drive file=build/test.img,format=raw,if=ide,index=1 \
  -net none -serial stdio -display none -no-reboot
```

(inside `timeout 60`, with serial output tee'd to `build/serial.log`).

## Limitations

- **Read-only.** No write/create/delete/rename, no FAT or FSInfo updates, no
  formatting. Writes will come with a writable storage layer.
- **One mount.** A `Vfs` owns one volume; there is no mount table, no drive
  letters, no multiple roots.
- **No permissions, no handles table.** `File` is a local read-only handle
  with an entry and an offset; there are no access rights, sharing modes,
  per-process handle tables or object references yet (see `SYSCALL-ARCH.md`
  for the planned `File`/`Dir`/`Handle` design).
- **No seek / partial streaming.** The storage layer exposes whole-entry
  reads, so `Vfs::read` reads a file from the start in one call and
  `cmd_type` is bounded by its buffer. Large files need a caller buffer that
  holds them.
- **ASCII case folding.** Non-ASCII names are matched byte-exactly, like the
  FAT layer below.
- **FAT32 only, single volume, polling AHCI.** Inherited from
  `rustos-storage`: no FAT12/16/exFAT, no USB/NVMe/virtio, no hotplug, no
  NCQ, one command slot. The filesystem sector size must equal the device
  sector size.
- **Path policy limits.** 1024-byte path, 255-byte component and 32
  components; a non-ASCII FAT long name that is valid in UTF-16 may exceed
  the byte limits.
- **32-bit FAT sizes.** File sizes come from the FAT directory entry (32
  bits); files are limited to 4 GiB - 1.
- Single-threaded, ring 0, no concurrent access to the same volume.

## Verified vs. not verified

Verified here:

- `cargo test`: 9 path unit tests and 8 integration tests over a real 64 MiB
  FAT32 image (generated by `rustos-storage/mktestdisk.py`, read through a
  file-backed `BlockDevice`), all passing.
- `cargo build --release --target x86_64-unknown-uefi -p vfs-selftest`.
- `./run.sh` in QEMU 10.2.1 + OVMF: AHCI init after `ExitBootServices`,
  FAT32 mount on the data port, `dir /`, `cd EFI/RustOS`, `dir`,
  `type HELLO.TXT`, `cd ..`, case-insensitive `stat`, bounded read of
  `kernel.efi`, `VFS SELFTEST OK`, ACPI S5 poweroff, QEMU exit 0.
- `fsck.vfat -n build/test.img`: clean.

Not verified:

- Real hardware (the self-test ran in QEMU with QEMU's AHCI and OVMF).
- Multi-volume mounts, write paths, handle tables, permissions, seek, and
  concurrent access: not implemented.
- Non-ASCII long names, 4 KiB-sector disks, GPT-partitioned data disks in
  QEMU: supported by the layers below only as far as their own tests cover
  them; this self-test uses a bare FAT32 volume with 512-byte sectors.
- The QEMU `vvfat` ESP is FAT16 and is intentionally rejected; the self-test
  never lists it.
