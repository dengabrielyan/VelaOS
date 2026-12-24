# RustOS storage stack (read-only)

A real, read-only storage stack for the RustOS kernel, running on bare metal
after `ExitBootServices`:

- **PCI** configuration space through 0xCF8/0xCFC, discovering the SATA/AHCI
  controller (class `0x01`, subclass `0x06`, prog-if `0x01`) and its BAR5
  (ABAR, MMIO).
- **AHCI/SATA** block driver: `CAP`/`VS` validation, `GHC.AE`, port
  stop/start (`PxCMD.ST`/`CR`/`FRE`), implemented-port enumeration (`PI`),
  SATA drive detection (`PxSSTS.DET=3`, `PxSIG=0x101`), IDENTIFY DEVICE
  (sector size, LBA48 capacity) and READ DMA EXT (LBA48) with a command
  list, command table, PRDT and received-FIS area in 4 KiB-aligned memory.
  Every wait is a bounded poll with a timeout; errors carry the live
  register values, and a failed IDENTIFY triggers one COMRESET + retry.
- **FAT32** read-only filesystem: BPB parsing, FAT cluster chains, 8.3 and
  long-file-name entries, case-insensitive traversal, directory listing and
  bounded file reads. Mounts a bare volume, an MBR partition or a GPT
  partition.

Stable Rust 1.98.1, `#![no_std]`, zero external crates, target
`x86_64-unknown-uefi` (the library also builds and tests on the host).

## Layout

| Path | Contents |
| --- | --- |
| `src/lib.rs` | crate root and re-exports |
| `src/port.rs` | x86 port I/O (`inb`/`outb`/`inw`/`outw`/`inl`/`outl`), `rdtsc`, `Deadline` |
| `src/pci.rs` | `PciAddress`, `PciConfig`, `scan_ahci`, `find_ahci`, `AhciController` |
| `src/ahci.rs` | `Ahci`, `Dma`, `IdentifyInfo`, `PortStatus`, `AhciError`, pure FIS/header/PRDT encoders |
| `src/block.rs` | `BlockDevice` trait and `BlockError` |
| `src/fat32.rs` | `Fat32<D>`, `Bpb`, `DirEntry`, `FatError`, LFN parser |
| `src/fnv.rs` | FNV-1a 64 |
| `tests/generated_image.rs` | end-to-end host test: Python builds an image, the Rust reader parses it |
| `selftest/` | the UEFI application (`storage-selftest.efi`) |
| `mktestdisk.py` | builds the deterministic FAT32 test disk |
| `run.sh` | build everything and boot it in QEMU + OVMF |

## Commands

```sh
# host unit + integration tests (no QEMU needed)
cargo test

# the library for the UEFI target
cargo check --target x86_64-unknown-uefi

# full end-to-end: build the test disk, build the UEFI app, boot QEMU
./run.sh
```

`cargo test` at the workspace root only builds the library, so the UEFI-only
self-test binary is never compiled for the host. There is deliberately no
default target in `.cargo/config.toml`: host tests stay on the host and the
UEFI build is requested explicitly.

## API

```rust
use rustos_storage::ahci::{Ahci, Dma};
use rustos_storage::fat32::Fat32;
use rustos_storage::pci::{enable_memory_and_bus_master, find_ahci};

// DMA memory must be static (it must never move) and identity mapped.
static mut DMA: Dma = Dma::new();

let controller = match find_ahci() {
    Some(controller) => controller,
    None => return, // no AHCI controller
};
enable_memory_and_bus_master(controller.address);
let dma = unsafe { &mut *core::ptr::addr_of_mut!(DMA) };
let mut ahci = match Ahci::new(controller.abar, dma) {
    Ok(ahci) => ahci,
    Err(error) => { /* print error */ return; }
};

// Scan ports: open_port() stops/starts the port and runs IDENTIFY.
for port in 0..32u8 {
    if ahci.ports_implemented() & (1 << port) == 0 { continue; }
    if let Ok(info) = ahci.open_port(port) {
        // info.model(), info.sector_size, info.capacity_sectors, info.lba48
    }
}

// Mount FAT32 on the currently open port and read a file.
if let Ok(mut fat) = Fat32::new(&mut ahci) {
    let _ = fat.list_dir("EFI/RustOS", |entry| {
        // entry.name(), entry.size, entry.first_cluster, entry.is_dir()
    });
    let mut buffer = [0u8; 4096];
    let _size = fat.read_file("EFI/RustOS/kernel.efi", &mut buffer);
}
```

Key types:

- `BlockDevice` (`sector_size`, `capacity_sectors`, `read_sectors`) is the
  seam between AHCI and FAT32; `&mut T` is a block device too, so a
  filesystem can borrow a driver.
- `Ahci::read_sectors` splits large requests to fit the 32 KiB bounce
  buffer. `Ahci::port_status(port)` returns a `PortStatus` snapshot.
- `Fat32::lookup(path)` returns a `DirEntry`; `read_entry` and
  `read_file` read into a caller buffer and refuse a buffer that is too
  small (`FatError::BufferTooSmall`).
- All errors are plain enums (`AhciError`, `FatError`, `BlockError`) that
  implement `Display` and carry the diagnostic registers or offsets.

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

On QEMU's q35 machine the AHCI controller is `00:1f.2` (Intel ICH9) and
`-drive if=ide,index=N` appears as SATA port N:

- port 0: the boot ESP, a QEMU `vvfat` view of `esp/` (`BOOTX64.EFI` is
  `storage-selftest.efi`). At this size `vvfat` is not FAT32, so the driver
  rejects it gracefully and moves on;
- port 1: `build/test.img`, a 64 MiB bare FAT32 volume written by
  `mktestdisk.py`, attached as a second raw drive.

OVMF boots `\EFI\BOOT\BOOTX64.EFI` from port 0. The self-test calls
`ExitBootServices`, then scans every AHCI port and identifies the test disk
by `/SENTINEL.TXT` (the ESP has no sentinel).

The test image is validated independently with `fsck.vfat -n` by `run.sh`
(when dosfstools is installed); it is clean.

## Verified output

`./run.sh` (ANSI escapes from OVMF removed, QEMU exit status 0):

```text
UEFI: watchdog disabled (0x0)
UEFI: memory map 5472 bytes, 114 descriptor(s) of 48 bytes, version 1
UEFI: ExitBootServices succeeded (attempt 1)
PCI: 1 AHCI controller(s) found, 1 with a memory BAR
PCI: 00:1f.2 vendor 8086 device 2922 ABAR 0x81010000
PCI: command register 0x0007 (memory space + bus master)
AHCI: ABAR 0x81010000, CAP 0xc0141f05, VS 0x00010000, PI 0x0000003f
AHCI: port 0: PxSSTS 0x00000113 DET=3 (device present, communication established), SIG 0x00000101 (SATA drive), PxCMD 0x00000006
AHCI: port 0: IDENTIFY: model "QEMU HARDDISK", 1032192 sectors x 512 bytes (504 MiB), LBA48=true, NCQ=true
FAT32: port 0: boot sector type "        "
FAT32: port 0: mount failed: no FAT32 volume found
AHCI: port 1: PxSSTS 0x00000113 DET=3 (device present, communication established), SIG 0x00000101 (SATA drive), PxCMD 0x00000006
AHCI: port 1: IDENTIFY: model "QEMU HARDDISK", 131072 sectors x 512 bytes (64 MiB), LBA48=true, NCQ=true
FAT32: port 1: boot sector type "FAT32   "
FAT32: port 1: label "RUSTOSTEST", partition LBA 0, 128992 clusters of 512 bytes, 2 FATs
FAT32: found sentinel SENTINEL.TXT (28 bytes, first cluster 7)
FAT32: sentinel content verified (28 bytes)
FAT32: EMPTY.BIN: 0 bytes
FAT32: DATA/SUB/NESTED.BIN: 5000 bytes, content verified
FAT32: root directory:
  FILE   SENTINEL.TXT                   28 bytes  cluster 7
  <DIR>  EFI                      cluster 3
  <DIR>  DATA                     cluster 5
  FILE   LongFileNameForLfnTest.txt       23 bytes  cluster 8
  FILE   EMPTY.BIN                       0 bytes  cluster 0
  FILE   BIG.BIN                     70000 bytes  cluster 9
FAT32: 6 root entries
FAT32: EFI/RustOS directory:
  FILE   kernel.efi                    634 bytes  cluster 146
  FILE   HELLO.TXT                      27 bytes  cluster 148
  FILE   README.TXT                     89 bytes  cluster 149
  FILE   MixedCase.Txt                  31 bytes  cluster 150
FAT32: 4 entries in EFI/RustOS
FAT32: EFI/RustOS/kernel.efi: 634 bytes, FNV1a64 0x1fde55093e4b3ab5
FAT32: checksum matches the expected 0x1fde55093e4b3ab5

STORAGE SELFTEST OK
ACPI: requesting S5 poweroff (q35 PM1a_CNT=0x604)
```

## Limitations

- **Read-only.** There is no write path: no file or directory writes, no
  FAT/FSInfo updates, no formatting.
- **SATA/AHCI only.** No ATAPI (so no optical drives), no USB mass storage,
  no NVMe, no virtio-blk, no SCSI HBA.
- **Polling, one command slot, no NCQ** (even when the drive advertises it),
  no port multiplier, no FIS-based switching, no hotplug: ports are scanned
  once at boot.
- **DMA is identity mapped.** The driver programs the controller with the
  virtual addresses of the DMA buffers. That is correct on UEFI after
  `ExitBootServices` (1:1 paging) and in a kernel with an identity-mapped
  physical window, but not behind an IOMMU or a higher-half-only mapping.
- **FAT32 only.** FAT12/FAT16/exFAT are rejected (this is why the small
  QEMU `vvfat` ESP is skipped). The filesystem sector size must equal the
  device logical sector size.
- **ASCII case folding.** Names are matched case-insensitively for ASCII;
  non-ASCII names must match byte-exactly.
- Single-threaded, ring 0, one HBA/port at a time; the caller owns the DMA
  buffers and must keep them in place.

## Verified vs. not verified

Verified here:

- `cargo test`: 46 library tests (BPB validation, LFN assembly and fallback,
  8.3 names, UTF-16/surrogates, case folding, cluster chains, EOC/bad/free/
  reserved/out-of-range markers, loop detection, short chains, bounds
  errors, MBR and GPT mounting, FNV vectors, AHCI FIS/header/PRDT encoders,
  DMA alignment) plus one end-to-end test that generates a real 64 MiB FAT32
  image with Python and reads it back through the Rust reader.
- `cargo check --target x86_64-unknown-uefi`.
- `./run.sh` in QEMU 10.2.1 + OVMF: PCI discovery, BAR5 MMIO, `GHC.AE`,
  port scan, IDENTIFY, LBA48, READ DMA EXT, FAT32 mount of a real disk,
  LFN/directory/multi-cluster/zero-byte reads, expected-checksum match,
  `STORAGE SELFTEST OK`, ACPI S5 poweroff, QEMU exit 0.
- `fsck.vfat -n build/test.img`: clean.

Not verified:

- The COMRESET/error-recovery path (`Ahci::reset_port`) is implemented but
  not exercised by the happy-path QEMU run; the stop/start path is.
- 4 KiB-sector disks, GPT disks in QEMU, ATAPI/USB devices, port multipliers
  and hotplug: unsupported or only covered by host tests, not hardware.
- Writing anything: by design there is no write support.
- Concurrent use from multiple cores or an IOMMU-protected DMA environment.
