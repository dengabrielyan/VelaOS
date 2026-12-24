//! AHCI (Advanced Host Controller Interface) SATA driver.
//!
//! Polled, single command slot, no NCQ, no port multiplier, no ATAPI. The
//! driver owns one set of DMA buffers ([`Dma`]) supplied by the caller; the
//! buffers must be identity mapped (virtual address == physical address),
//! which holds in the UEFI self-test after `ExitBootServices`.
//!
//! The flow is the one from the AHCI 1.3 specification:
//!
//! 1. validate `CAP`/`VS`, set `GHC.AE`;
//! 2. per port: stop the DMA engines (`PxCMD.ST`/`FRE`), point `PxCLB`/
//!    `PxFB` at the DMA buffers, clear `PxIS`/`PxSERR`, start `FRE` then `ST`;
//! 3. IDENTIFY DEVICE (0xEC) for sector size and LBA48 capacity;
//! 4. READ DMA EXT (0x25) with one PRDT entry per command.
//!
//! All waits are bounded by a [`Deadline`] and report the live register
//! values on timeout, so a dead port produces a diagnosis instead of a hang.

use core::sync::atomic::{compiler_fence, Ordering};

use crate::block::{BlockDevice, BlockError};
use crate::port::{delay_cycles, Deadline};

// ---------------------------------------------------------------------------
// HBA registers (offsets from ABAR)
// ---------------------------------------------------------------------------

pub const HBA_CAP: usize = 0x00;
pub const HBA_GHC: usize = 0x04;
pub const HBA_IS: usize = 0x08;
pub const HBA_PI: usize = 0x0C;
pub const HBA_VS: usize = 0x10;

/// `GHC.AE` -- AHCI Enable.
pub const GHC_AE: u32 = 1 << 31;
/// `GHC.HR` -- HBA Reset.
pub const GHC_HR: u32 = 1;
/// `GHC.IE` -- interrupt enable.
pub const GHC_IE: u32 = 1 << 1;

/// First port register block.
pub const PORT_BASE: usize = 0x100;
/// Distance between port register blocks.
pub const PORT_STRIDE: usize = 0x80;
/// Largest port count defined by AHCI.
pub const MAX_PORTS: u8 = 32;

// Port registers (offsets from the port base).
pub const PX_CLB: usize = 0x00;
pub const PX_CLBU: usize = 0x04;
pub const PX_FB: usize = 0x08;
pub const PX_FBU: usize = 0x0C;
pub const PX_IS: usize = 0x10;
pub const PX_IE: usize = 0x14;
pub const PX_CMD: usize = 0x18;
pub const PX_TFD: usize = 0x20;
pub const PX_SIG: usize = 0x24;
pub const PX_SSTS: usize = 0x28;
pub const PX_SCTL: usize = 0x2C;
pub const PX_SERR: usize = 0x30;
pub const PX_SACT: usize = 0x34;
pub const PX_CI: usize = 0x38;

// PxCMD bits.
pub const CMD_ST: u32 = 1 << 0;
pub const CMD_SUD: u32 = 1 << 1;
pub const CMD_POD: u32 = 1 << 2;
pub const CMD_CLO: u32 = 1 << 3;
pub const CMD_FRE: u32 = 1 << 4;
pub const CMD_CCS_MASK: u32 = 0x1F << 8;
pub const CMD_FR: u32 = 1 << 14;
pub const CMD_CR: u32 = 1 << 15;
pub const CMD_ICC_MASK: u32 = 0xF << 28;

// PxTFD bits.
pub const TFD_ERR: u32 = 1 << 0;
pub const TFD_DRQ: u32 = 1 << 3;
pub const TFD_BSY: u32 = 1 << 7;

// PxSSTS fields.
pub const SSTS_DET_MASK: u32 = 0xF;
pub const SSTS_DET_PRESENT: u32 = 3;
pub const SSTS_SPD_SHIFT: u32 = 4;
pub const SSTS_IPM_SHIFT: u32 = 8;

// PxIS bits.
pub const IS_DHRS: u32 = 1 << 0;
pub const IS_PSS: u32 = 1 << 1;
pub const IS_DSS: u32 = 1 << 2;
pub const IS_SDBS: u32 = 1 << 3;
pub const IS_UFS: u32 = 1 << 4;
pub const IS_DPS: u32 = 1 << 5;
pub const IS_PCS: u32 = 1 << 6;
pub const IS_DMPS: u32 = 1 << 7;
pub const IS_PRCS: u32 = 1 << 22;
pub const IS_IPMS: u32 = 1 << 23;
pub const IS_OFS: u32 = 1 << 24;
pub const IS_INFS: u32 = 1 << 26;
pub const IS_IFS: u32 = 1 << 27;
pub const IS_HBDS: u32 = 1 << 28;
pub const IS_HBFS: u32 = 1 << 29;
pub const IS_TFE: u32 = 1 << 30;

/// Bits that mean a command failed (normal completion bits are excluded).
pub const IS_ERROR_MASK: u32 =
    IS_TFE | IS_HBFS | IS_HBDS | IS_IFS | IS_INFS | IS_OFS | IS_IPMS | IS_PRCS | IS_DMPS;

// Device signatures (PxSIG).
pub const SIG_ATA: u32 = 0x0000_0101;
pub const SIG_ATAPI: u32 = 0xEB14_0101;
pub const SIG_SEMB: u32 = 0xC33C_0101;
pub const SIG_PM: u32 = 0x9669_0101;

// ATA commands.
pub const ATA_CMD_IDENTIFY: u8 = 0xEC;
pub const ATA_CMD_READ_DMA: u8 = 0xC8;
pub const ATA_CMD_READ_DMA_EXT: u8 = 0x25;

/// Size of the received FIS area.
pub const FIS_AREA_SIZE: usize = 256;
/// Offset of the D2H register FIS inside the received FIS area.
pub const FIS_D2H_OFFSET: usize = 0x40;

// ---------------------------------------------------------------------------
// DMA memory
// ---------------------------------------------------------------------------

/// Command list: 32 command headers of 32 bytes, 1 KiB aligned.
#[repr(C, align(1024))]
pub struct CmdList(pub [u8; 1024]);

/// Received FIS area, 256-byte aligned.
#[repr(C, align(256))]
pub struct FisBuf(pub [u8; FIS_AREA_SIZE]);

/// One command table (CFIS + ACMD + PRDT), 128-byte aligned.
#[repr(C, align(128))]
pub struct CmdTable(pub [u8; 4096]);

/// Bounce buffer for IDENTIFY data and disk sectors, 4 KiB aligned.
#[repr(C, align(4096))]
pub struct DataBuf(pub [u8; 32768]);

/// All DMA memory needed by the driver.
///
/// Place it in a `static` (or any location that will not move) and hand it to
/// [`Ahci::new`]: the controller is programmed with its physical addresses.
#[repr(C, align(4096))]
pub struct Dma {
    /// Offset 0, 4 KiB aligned.
    pub cmd_list: CmdList,
    _pad0: [u8; 3072],
    /// Offset 4096, 4 KiB aligned.
    pub fis: FisBuf,
    _pad1: [u8; 3840],
    /// Offset 8192, 4 KiB aligned.
    pub table: CmdTable,
    /// Offset 12288, 4 KiB aligned.
    pub data: DataBuf,
}

impl Dma {
    pub const fn new() -> Self {
        Self {
            cmd_list: CmdList([0; 1024]),
            _pad0: [0; 3072],
            fis: FisBuf([0; FIS_AREA_SIZE]),
            _pad1: [0; 3840],
            table: CmdTable([0; 4096]),
            data: DataBuf([0; 32768]),
        }
    }

    pub fn cmd_list_addr(&self) -> u64 {
        self.cmd_list.0.as_ptr() as u64
    }

    pub fn fis_addr(&self) -> u64 {
        self.fis.0.as_ptr() as u64
    }

    pub fn table_addr(&self) -> u64 {
        self.table.0.as_ptr() as u64
    }

    pub fn data_addr(&self) -> u64 {
        self.data.0.as_ptr() as u64
    }

    pub fn data_len(&self) -> usize {
        self.data.0.len()
    }

    fn table_mut(&mut self) -> &mut [u8] {
        &mut self.table.0
    }

    fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data.0
    }

    fn cmd_list_mut(&mut self) -> &mut [u8] {
        &mut self.cmd_list.0
    }
}

impl Default for Dma {
    fn default() -> Self {
        Self::new()
    }
}

// The DMA layout is part of the hardware contract; catch a bad size or
// alignment at compile time.
const _: () = assert!(core::mem::offset_of!(Dma, cmd_list) % 1024 == 0);
const _: () = assert!(core::mem::offset_of!(Dma, fis) % 256 == 0);
const _: () = assert!(core::mem::offset_of!(Dma, table) % 128 == 0);
const _: () = assert!(core::mem::offset_of!(Dma, data) % 4096 == 0);
// The self-test requirement is stricter than the AHCI spec: every DMA area
// lives on its own 4 KiB boundary.
const _: () = assert!(core::mem::offset_of!(Dma, cmd_list) % 4096 == 0);
const _: () = assert!(core::mem::offset_of!(Dma, fis) % 4096 == 0);
const _: () = assert!(core::mem::offset_of!(Dma, table) % 4096 == 0);

// ---------------------------------------------------------------------------
// Pure protocol helpers (host-testable)
// ---------------------------------------------------------------------------

/// Build a 64-byte Register Host-to-Device FIS.
///
/// `lba` is only used for LBA commands (`None` for IDENTIFY); `count` is the
/// transfer length in sectors.
pub fn build_h2d_fis(fis: &mut [u8; 64], command: u8, lba: Option<u64>, count: u16, device: u8) {
    fis.fill(0);
    fis[0] = 0x27; // FIS type: Register H2D
    fis[1] = 0x80; // C = 1 (command update), no port multiplier
    fis[2] = command;
    fis[7] = device;
    if let Some(lba) = lba {
        fis[4] = lba as u8;
        fis[5] = (lba >> 8) as u8;
        fis[6] = (lba >> 16) as u8;
        if command == ATA_CMD_READ_DMA {
            // The legacy command puts bits 24..27 in the device register.
            fis[7] |= ((lba >> 24) & 0x0f) as u8;
        } else {
            fis[8] = (lba >> 24) as u8;
            fis[9] = (lba >> 32) as u8;
            fis[10] = (lba >> 40) as u8;
        }
    }
    fis[12] = count as u8;
    fis[13] = (count >> 8) as u8;
}

/// Encode one command header (32 bytes).
pub fn command_header(cfl: u8, write: bool, prdtl: u16, ctba: u64) -> [u8; 32] {
    let mut header = [0u8; 32];
    header[0] = cfl & 0x1F;
    if write {
        header[0] |= 1 << 6; // W
    }
    header[2] = (prdtl & 0xFF) as u8;
    header[3] = (prdtl >> 8) as u8;
    header[8..16].copy_from_slice(&ctba.to_le_bytes());
    header
}

/// Encode one PRDT entry (16 bytes).
pub fn prdt_entry(dba: u64, byte_count: usize) -> [u8; 16] {
    let mut entry = [0u8; 16];
    entry[0..8].copy_from_slice(&dba.to_le_bytes());
    let dbc = (byte_count.saturating_sub(1) & 0x003F_FFFF) as u32;
    entry[12..16].copy_from_slice(&dbc.to_le_bytes());
    entry
}

/// Decode the DET field of PxSSTS.
pub fn ssts_det(ssts: u32) -> u32 {
    ssts & SSTS_DET_MASK
}

/// Decode the speed (Gen1/2/3) field of PxSSTS.
pub fn ssts_speed(ssts: u32) -> u32 {
    (ssts >> SSTS_SPD_SHIFT) & 0xF
}

/// Human-readable name for a SATA signature.
pub fn signature_name(sig: u32) -> &'static str {
    match sig {
        SIG_ATA => "SATA drive",
        SIG_ATAPI => "ATAPI drive",
        SIG_SEMB => "Enclosure management bridge",
        SIG_PM => "Port multiplier",
        0xFFFF_FFFF => "no device",
        _ => "unknown",
    }
}

/// Human-readable name for a DET value.
pub fn det_name(det: u32) -> &'static str {
    match det {
        0 => "no device",
        1 => "device present, no communication",
        2 => "device present, communication not established",
        3 => "device present, communication established",
        4 => "offline",
        _ => "unknown",
    }
}

fn trim_ata_string(raw: &[u8]) -> ([u8; 40], usize) {
    let mut out = [0u8; 40];
    let mut len = 0usize;
    for &byte in raw {
        if len == out.len() {
            break;
        }
        if byte == 0 {
            continue;
        }
        out[len] = byte;
        len += 1;
    }
    while len > 0 && out[len - 1] == b' ' {
        len -= 1;
    }
    (out, len)
}

/// The result of IDENTIFY DEVICE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdentifyInfo {
    model: [u8; 40],
    model_len: u8,
    /// Logical sector size in bytes.
    pub sector_size: u32,
    /// LBA48 (or LBA28 when LBA48 is unsupported) capacity in sectors.
    pub capacity_sectors: u64,
    pub lba48: bool,
    pub ncq: bool,
}

impl IdentifyInfo {
    /// Parse the 256 IDENTIFY words (little-endian, as stored on the wire).
    pub fn from_words(words: &[u16; 256]) -> Result<Self, AhciError> {
        let lba48 = words[83] & (1 << 10) != 0;
        let capacity = if lba48 {
            (words[100] as u64)
                | ((words[101] as u64) << 16)
                | ((words[102] as u64) << 32)
                | ((words[103] as u64) << 48)
        } else {
            (words[60] as u64) | ((words[61] as u64) << 16)
        };
        if capacity == 0 {
            return Err(AhciError::IdentifyInvalid {
                reason: "zero capacity",
            });
        }

        if capacity > (1u64 << if lba48 { 48 } else { 28 }) {
            return Err(AhciError::IdentifyInvalid {
                reason: "capacity exceeds LBA address width",
            });
        }

        // Word 106 is valid only when bits 15:14 are 01. With bit 12 set,
        // words 117-118 specify a count of 16-bit words, not bytes.
        let sector_size = if words[106] & 0xd000 == 0x5000 {
            let count = u32::from(words[117]) | (u32::from(words[118]) << 16);
            count.checked_mul(2).ok_or(AhciError::IdentifyInvalid {
                reason: "bad logical sector size",
            })?
        } else {
            512
        };
        if !(512..=4096).contains(&sector_size) || !sector_size.is_power_of_two() {
            return Err(AhciError::IdentifyInvalid {
                reason: "bad logical sector size",
            });
        }

        // Model is words 27..47, ASCII, high byte first within each word.
        let mut raw = [0u8; 40];
        for (i, chunk) in raw.chunks_mut(2).enumerate() {
            let word = words[27 + i];
            chunk[0] = (word >> 8) as u8;
            chunk[1] = word as u8;
        }
        let (model, model_len) = trim_ata_string(&raw);

        Ok(Self {
            model,
            model_len: model_len as u8,
            sector_size,
            capacity_sectors: capacity,
            lba48,
            ncq: words[76] & (1 << 8) != 0,
        })
    }

    pub fn model(&self) -> &str {
        core::str::from_utf8(&self.model[..self.model_len as usize]).unwrap_or("?")
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Everything the AHCI driver can report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AhciError {
    /// The ABAR address is not usable on this machine.
    MmioUnavailable { abar: u64 },
    /// `CAP` read back as all ones: no AHCI controller at that address.
    CapabilityInvalid { cap: u32 },
    /// Unknown AHCI version.
    VersionUnsupported { version: u32 },
    /// `GHC.AE` never read back set.
    AeTimeout { ghc: u32 },
    /// Port index outside the implemented set.
    PortNotImplemented { port: u8, pi: u32 },
    /// No device, or the link is not established.
    NoDevice { port: u8, ssts: u32 },
    /// A device is present but is not a plain SATA drive.
    SignatureUnsupported { port: u8, sig: u32 },
    /// The port had commands in flight and never went idle.
    PortBusy { port: u8, cmd: u32, ci: u32 },
    /// `PxCMD.ST`/`FRE` did not clear.
    PortStopTimeout { port: u8, cmd: u32 },
    /// `PxCMD.FR` or `PxCMD.CR` did not set.
    PortStartTimeout {
        port: u8,
        cmd: u32,
        which: &'static str,
    },
    /// COMRESET did not bring the link back.
    ResetTimeout { port: u8, ssts: u32 },
    /// A command never completed.
    CommandTimeout {
        port: u8,
        px_is: u32,
        px_tfd: u32,
        px_serr: u32,
        ci: u32,
    },
    /// The device reported an error for a command.
    CommandFailed {
        port: u8,
        px_is: u32,
        px_tfd: u32,
        px_serr: u32,
        status: u8,
        error: u8,
    },
    /// IDENTIFY returned data we cannot use.
    IdentifyInvalid { reason: &'static str },
    /// No port was opened yet.
    NoActivePort,
    /// The read range is outside the disk.
    OutOfRange { lba: u64, count: u32, capacity: u64 },
    /// The caller's buffer cannot hold the transfer.
    BufferTooSmall { buffer: usize, needed: usize },
}

impl core::fmt::Display for AhciError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AhciError::MmioUnavailable { abar } => {
                write!(f, "ABAR {:#x} is not usable as MMIO", abar)
            }
            AhciError::CapabilityInvalid { cap } => {
                write!(f, "no AHCI controller: CAP reads {:#010x}", cap)
            }
            AhciError::VersionUnsupported { version } => {
                write!(f, "unsupported AHCI version {:#010x}", version)
            }
            AhciError::AeTimeout { ghc } => {
                write!(f, "GHC.AE did not set (GHC {:#010x})", ghc)
            }
            AhciError::PortNotImplemented { port, pi } => {
                write!(f, "port {} is not implemented (PI {:#010x})", port, pi)
            }
            AhciError::NoDevice { port, ssts } => write!(
                f,
                "port {}: no device (PxSSTS {:#010x}, DET={} {})",
                port,
                ssts,
                ssts_det(*ssts),
                det_name(ssts_det(*ssts))
            ),
            AhciError::SignatureUnsupported { port, sig } => write!(
                f,
                "port {}: unsupported signature {:#010x} ({})",
                port,
                sig,
                signature_name(*sig)
            ),
            AhciError::PortBusy { port, cmd, ci } => {
                write!(f, "port {} busy: PxCMD {:#010x} PxCI {:#010x}", port, cmd, ci)
            }
            AhciError::PortStopTimeout { port, cmd } => {
                write!(f, "port {} did not stop: PxCMD {:#010x}", port, cmd)
            }
            AhciError::PortStartTimeout { port, cmd, which } => {
                write!(f, "port {} did not start ({}): PxCMD {:#010x}", port, which, cmd)
            }
            AhciError::ResetTimeout { port, ssts } => {
                write!(f, "port {} COMRESET timeout: PxSSTS {:#010x}", port, ssts)
            }
            AhciError::CommandTimeout { port, px_is, px_tfd, px_serr, ci } => write!(
                f,
                "port {} command timeout: PxIS {:#010x} PxTFD {:#010x} PxSERR {:#010x} PxCI {:#010x}",
                port, px_is, px_tfd, px_serr, ci
            ),
            AhciError::CommandFailed { port, px_is, px_tfd, px_serr, status, error } => write!(
                f,
                "port {} command failed: status {:#04x} error {:#04x} \
                 PxIS {:#010x} PxTFD {:#010x} PxSERR {:#010x}",
                port, status, error, px_is, px_tfd, px_serr
            ),
            AhciError::IdentifyInvalid { reason } => {
                write!(f, "IDENTIFY data invalid: {}", reason)
            }
            AhciError::NoActivePort => write!(f, "no port has been opened"),
            AhciError::OutOfRange { lba, count, capacity } => write!(
                f,
                "read of {} sector(s) at LBA {} past capacity {}",
                count, lba, capacity
            ),
            AhciError::BufferTooSmall { buffer, needed } => {
                write!(f, "buffer too small: {} bytes for {} needed", buffer, needed)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Port status snapshot
// ---------------------------------------------------------------------------

/// A snapshot of one AHCI port's registers.
#[derive(Clone, Copy, Debug)]
pub struct PortStatus {
    pub port: u8,
    pub ssts: u32,
    pub sig: u32,
    pub cmd: u32,
    pub is: u32,
    pub tfd: u32,
    pub serr: u32,
}

impl PortStatus {
    pub fn det(&self) -> u32 {
        ssts_det(self.ssts)
    }

    pub fn speed(&self) -> u32 {
        ssts_speed(self.ssts)
    }

    pub fn device_present(&self) -> bool {
        self.det() == SSTS_DET_PRESENT
    }

    pub fn is_sata(&self) -> bool {
        self.sig == SIG_ATA
    }
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// The AHCI driver, bound to one HBA and (after [`Ahci::open_port`]) one port.
pub struct Ahci<'d> {
    abar: usize,
    dma: &'d mut Dma,
    cap: u32,
    version: u32,
    ports_implemented: u32,
    active_port: Option<u8>,
    sector_size: u32,
    capacity_sectors: u64,
    lba48: bool,
    model: [u8; 40],
    last_error: Option<AhciError>,
}

impl<'d> Ahci<'d> {
    /// Bind to the HBA at physical address `abar` using caller-owned DMA
    /// memory. Validates `CAP`/`VS` and enables `GHC.AE`.
    pub fn new(abar: u64, dma: &'d mut Dma) -> Result<Self, AhciError> {
        if abar == 0 || abar > usize::MAX as u64 {
            return Err(AhciError::MmioUnavailable { abar });
        }
        let abar = abar as usize;
        let cap = mmio_read(abar + HBA_CAP);
        let version = mmio_read(abar + HBA_VS);
        if cap == 0xFFFF_FFFF || cap == 0 {
            return Err(AhciError::CapabilityInvalid { cap });
        }
        if version == 0xFFFF_FFFF {
            return Err(AhciError::VersionUnsupported { version });
        }
        let ports_implemented = mmio_read(abar + HBA_PI);

        let mut driver = Self {
            abar,
            dma,
            cap,
            version,
            ports_implemented,
            active_port: None,
            sector_size: 512,
            capacity_sectors: 0,
            lba48: false,
            model: [0; 40],
            last_error: None,
        };

        // GHC.AE must be set before any port is used.
        let ghc = driver.hba_read(HBA_GHC);
        driver.hba_write(HBA_GHC, ghc | GHC_AE);
        let deadline = Deadline::new();
        loop {
            let ghc = driver.hba_read(HBA_GHC);
            if ghc & GHC_AE != 0 {
                break;
            }
            if deadline.expired() {
                return Err(AhciError::AeTimeout { ghc });
            }
        }
        // Polled operation: no HBA interrupts.
        let ghc = driver.hba_read(HBA_GHC);
        driver.hba_write(HBA_GHC, (ghc | GHC_AE) & !GHC_IE);
        driver.hba_write(HBA_IS, 0xFFFF_FFFF);
        Ok(driver)
    }

    /// Host capability register.
    pub fn cap(&self) -> u32 {
        self.cap
    }

    /// AHCI version register.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Implemented-ports bitmap.
    pub fn ports_implemented(&self) -> u32 {
        self.ports_implemented
    }

    /// ABAR physical address.
    pub fn abar(&self) -> u64 {
        self.abar as u64
    }

    /// The port opened last, if any.
    pub fn active_port(&self) -> Option<u8> {
        self.active_port
    }

    /// Logical sector size of the active disk.
    pub fn sector_size(&self) -> u32 {
        self.sector_size
    }

    /// Capacity of the active disk in sectors.
    pub fn capacity_sectors(&self) -> u64 {
        self.capacity_sectors
    }

    /// Model string of the active disk.
    pub fn model(&self) -> &str {
        let len = self
            .model
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.model.len());
        core::str::from_utf8(&self.model[..len]).unwrap_or("?")
    }

    /// The error of the most recent failed operation, for callers that only
    /// see a generic [`BlockError`] through the FAT32 layer.
    pub fn last_error(&self) -> Option<AhciError> {
        self.last_error
    }

    /// Read the registers of one port.
    pub fn port_status(&self, port: u8) -> PortStatus {
        PortStatus {
            port,
            ssts: self.port_read(port, PX_SSTS),
            sig: self.port_read(port, PX_SIG),
            cmd: self.port_read(port, PX_CMD),
            is: self.port_read(port, PX_IS),
            tfd: self.port_read(port, PX_TFD),
            serr: self.port_read(port, PX_SERR),
        }
    }

    /// Stop the port's DMA engines and bring the link back with a COMRESET.
    pub fn reset_port(&mut self, port: u8) -> Result<(), AhciError> {
        self.require_port(port)?;
        self.stop_port(port)?;
        let sctl = self.port_read(port, PX_SCTL);
        self.port_write(port, PX_SCTL, (sctl & !0xF) | 1); // DET = 1: COMRESET
        delay_cycles(10_000_000); // >= 1 ms at up to 5 GHz
        self.port_write(port, PX_SCTL, sctl & !0xF); // DET = 0: normal
        delay_cycles(10_000_000);
        let deadline = Deadline::new();
        loop {
            let ssts = self.port_read(port, PX_SSTS);
            if ssts_det(ssts) == SSTS_DET_PRESENT {
                return Ok(());
            }
            if deadline.expired() {
                return Err(AhciError::ResetTimeout { port, ssts });
            }
        }
    }

    /// Open a port: stop it, program the DMA areas, start it and run
    /// IDENTIFY DEVICE. On a command error the port is COMRESET and the
    /// IDENTIFY is retried once.
    pub fn open_port(&mut self, port: u8) -> Result<IdentifyInfo, AhciError> {
        self.require_port(port)?;
        let ssts = self.port_read(port, PX_SSTS);
        if ssts_det(ssts) != SSTS_DET_PRESENT {
            return Err(AhciError::NoDevice { port, ssts });
        }
        let sig = self.port_read(port, PX_SIG);
        if sig != SIG_ATA {
            return Err(AhciError::SignatureUnsupported { port, sig });
        }

        // The DMA areas are shared by all ports: stop the previously opened
        // port before pointing this one at them.
        if let Some(previous) = self.active_port {
            if previous != port {
                let _ = self.stop_port(previous);
            }
            self.active_port = None;
        }

        self.stop_port(port)?;
        self.program_port_dma(port)?;
        self.clear_port_errors(port);
        self.start_port(port)?;

        let info = match self.identify(port) {
            Ok(info) => info,
            Err(first) => {
                // One recovery attempt: full port reset, then try again.
                self.last_error = Some(first);
                self.reset_port(port)?;
                self.program_port_dma(port)?;
                self.clear_port_errors(port);
                self.start_port(port)?;
                self.identify(port)?
            }
        };

        self.active_port = Some(port);
        self.sector_size = info.sector_size;
        self.capacity_sectors = info.capacity_sectors;
        self.lba48 = info.lba48;
        self.model = info.model;
        Ok(info)
    }

    /// Read sectors from the active port. Splits the request to fit the DMA
    /// bounce buffer (32 KiB).
    pub fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), AhciError> {
        let result = self.read_sectors_inner(lba, count, buf);
        if let Err(error) = result {
            self.last_error = Some(error);
        }
        result
    }

    fn read_sectors_inner(
        &mut self,
        mut lba: u64,
        count: u32,
        buf: &mut [u8],
    ) -> Result<(), AhciError> {
        let port = self.active_port.ok_or(AhciError::NoActivePort)?;
        let sector_size = self.sector_size as usize;
        if count == 0 {
            return Ok(());
        }
        let needed =
            (count as usize)
                .checked_mul(sector_size)
                .ok_or(AhciError::BufferTooSmall {
                    buffer: buf.len(),
                    needed: usize::MAX,
                })?;
        if buf.len() < needed {
            return Err(AhciError::BufferTooSmall {
                buffer: buf.len(),
                needed,
            });
        }
        let end = lba.checked_add(count as u64).ok_or(AhciError::OutOfRange {
            lba,
            count,
            capacity: self.capacity_sectors,
        })?;
        if end > self.capacity_sectors {
            return Err(AhciError::OutOfRange {
                lba,
                count,
                capacity: self.capacity_sectors,
            });
        }

        let per_command = (self.dma.data_len() / sector_size).max(1) as u32;
        let mut done = 0u32;
        let mut offset = 0usize;
        while done < count {
            let chunk = core::cmp::min(count - done, per_command);
            let bytes = chunk as usize * sector_size;
            self.issue_command(
                port,
                if self.lba48 {
                    ATA_CMD_READ_DMA_EXT
                } else {
                    ATA_CMD_READ_DMA
                },
                Some(lba),
                chunk as u16,
                bytes,
                false,
            )?;
            buf[offset..offset + bytes].copy_from_slice(&self.dma.data_mut()[..bytes]);
            lba += chunk as u64;
            done += chunk;
            offset += bytes;
        }
        Ok(())
    }

    fn identify(&mut self, port: u8) -> Result<IdentifyInfo, AhciError> {
        self.issue_command(port, ATA_CMD_IDENTIFY, None, 0, 512, false)?;
        let data = self.dma.data_mut();
        let mut words = [0u16; 256];
        for (i, word) in words.iter_mut().enumerate() {
            *word = u16::from_le_bytes([data[2 * i], data[2 * i + 1]]);
        }
        IdentifyInfo::from_words(&words)
    }

    fn issue_command(
        &mut self,
        port: u8,
        command: u8,
        lba: Option<u64>,
        count: u16,
        byte_count: usize,
        write: bool,
    ) -> Result<(), AhciError> {
        // The port must be idle before a new command list entry is written.
        let deadline = Deadline::new();
        loop {
            let ci = self.port_read(port, PX_CI);
            if ci == 0 {
                break;
            }
            if deadline.expired() {
                return Err(AhciError::PortBusy {
                    port,
                    cmd: self.port_read(port, PX_CMD),
                    ci,
                });
            }
        }
        let tfd = self.port_read(port, PX_TFD);
        if tfd & (TFD_BSY | TFD_DRQ) != 0 {
            return Err(AhciError::PortBusy {
                port,
                cmd: self.port_read(port, PX_CMD),
                ci: 0,
            });
        }
        self.clear_port_errors(port);

        // Command table: CFIS (64 B), ACMD (32 B), reserved, PRDT.
        let dba = self.dma.data_addr();
        let table = self.dma.table_mut();
        table[..128].fill(0);
        let mut fis = [0u8; 64];
        build_h2d_fis(
            &mut fis,
            command,
            lba,
            count,
            if lba.is_some() { 0x40 } else { 0 },
        );
        table[..64].copy_from_slice(&fis);

        let prdtl: u16 = if byte_count > 0 {
            table[128..144].copy_from_slice(&prdt_entry(dba, byte_count));
            1
        } else {
            0
        };

        let ctba = self.dma.table_addr();
        let header = command_header(5, write, prdtl, ctba);
        self.dma.cmd_list_mut()[..32].copy_from_slice(&header);

        // The command header, FIS and PRDT must be visible to the HBA before
        // the doorbell (PxCI) is rung.
        compiler_fence(Ordering::SeqCst);
        self.port_write(port, PX_CI, 1);

        let deadline = Deadline::new();
        let mut px_is;
        loop {
            px_is = self.port_read(port, PX_IS);
            if px_is & IS_ERROR_MASK != 0 {
                break;
            }
            if self.port_read(port, PX_CI) & 1 == 0 {
                break;
            }
            if deadline.expired() {
                let px_tfd = self.port_read(port, PX_TFD);
                let px_serr = self.port_read(port, PX_SERR);
                let ci = self.port_read(port, PX_CI);
                self.clear_port_errors(port);
                return Err(AhciError::CommandTimeout {
                    port,
                    px_is,
                    px_tfd,
                    px_serr,
                    ci,
                });
            }
        }

        let px_tfd = self.port_read(port, PX_TFD);
        let px_serr = self.port_read(port, PX_SERR);
        self.clear_port_errors(port);

        if px_is & IS_ERROR_MASK != 0 || px_tfd & TFD_ERR != 0 {
            let status = self.fis_status(FIS_D2H_OFFSET + 2);
            let error = self.fis_status(FIS_D2H_OFFSET + 3);
            return Err(AhciError::CommandFailed {
                port,
                px_is,
                px_tfd,
                px_serr,
                status,
                error,
            });
        }
        Ok(())
    }

    fn fis_status(&self, offset: usize) -> u8 {
        self.dma.fis.0.get(offset).copied().unwrap_or(0)
    }

    fn require_port(&self, port: u8) -> Result<(), AhciError> {
        if port >= MAX_PORTS || self.ports_implemented & (1 << port) == 0 {
            return Err(AhciError::PortNotImplemented {
                port,
                pi: self.ports_implemented,
            });
        }
        Ok(())
    }

    fn stop_port(&mut self, port: u8) -> Result<(), AhciError> {
        let mut cmd = self.port_read(port, PX_CMD);
        cmd &= !(CMD_ST | CMD_FRE);
        cmd &= !CMD_ICC_MASK; // ICC = 0: active power state
        self.port_write(port, PX_CMD, cmd);
        let deadline = Deadline::new();
        loop {
            let cmd = self.port_read(port, PX_CMD);
            if cmd & (CMD_CR | CMD_FR) == 0 {
                return Ok(());
            }
            if deadline.expired() {
                return Err(AhciError::PortStopTimeout { port, cmd });
            }
        }
    }

    fn program_port_dma(&mut self, port: u8) -> Result<(), AhciError> {
        let clb = self.dma.cmd_list_addr();
        let fb = self.dma.fis_addr();
        self.port_write(port, PX_CLB, clb as u32);
        self.port_write(port, PX_CLBU, (clb >> 32) as u32);
        self.port_write(port, PX_FB, fb as u32);
        self.port_write(port, PX_FBU, (fb >> 32) as u32);
        Ok(())
    }

    fn start_port(&mut self, port: u8) -> Result<(), AhciError> {
        let cmd = self.port_read(port, PX_CMD);
        self.port_write(port, PX_CMD, cmd | CMD_FRE | CMD_SUD | CMD_POD);
        let deadline = Deadline::new();
        loop {
            let cmd = self.port_read(port, PX_CMD);
            if cmd & CMD_FR != 0 {
                break;
            }
            if deadline.expired() {
                return Err(AhciError::PortStartTimeout {
                    port,
                    cmd,
                    which: "FRE/FR",
                });
            }
        }
        let cmd = self.port_read(port, PX_CMD);
        self.port_write(port, PX_CMD, cmd | CMD_ST);
        let deadline = Deadline::new();
        loop {
            let cmd = self.port_read(port, PX_CMD);
            if cmd & CMD_CR != 0 {
                return Ok(());
            }
            if deadline.expired() {
                return Err(AhciError::PortStartTimeout {
                    port,
                    cmd,
                    which: "ST/CR",
                });
            }
        }
    }

    fn clear_port_errors(&mut self, port: u8) {
        self.port_write(port, PX_IS, 0xFFFF_FFFF);
        self.port_write(port, PX_SERR, 0xFFFF_FFFF);
    }

    #[inline]
    fn hba_read(&self, offset: usize) -> u32 {
        mmio_read(self.abar + offset)
    }

    #[inline]
    fn hba_write(&mut self, offset: usize, value: u32) {
        mmio_write(self.abar + offset, value);
    }

    #[inline]
    fn port_read(&self, port: u8, offset: usize) -> u32 {
        mmio_read(self.abar + PORT_BASE + port as usize * PORT_STRIDE + offset)
    }

    #[inline]
    fn port_write(&mut self, port: u8, offset: usize, value: u32) {
        mmio_write(
            self.abar + PORT_BASE + port as usize * PORT_STRIDE + offset,
            value,
        );
    }
}

impl BlockDevice for Ahci<'_> {
    fn sector_size(&self) -> u32 {
        self.sector_size
    }

    fn capacity_sectors(&self) -> u64 {
        self.capacity_sectors
    }

    fn read_sectors(&mut self, lba: u64, count: u32, buf: &mut [u8]) -> Result<(), BlockError> {
        match Ahci::read_sectors(self, lba, count, buf) {
            Ok(()) => Ok(()),
            Err(error) => Err(match error {
                AhciError::OutOfRange { .. } => BlockError::OutOfRange {
                    lba,
                    count,
                    capacity: self.capacity_sectors,
                },
                AhciError::BufferTooSmall { buffer, needed } => {
                    BlockError::BufferTooSmall { buffer, needed }
                }
                _ => BlockError::Io { lba, count },
            }),
        }
    }
}

#[inline]
fn mmio_read(address: usize) -> u32 {
    // SAFETY: the caller passes an address inside the identity-mapped ABAR of
    // a real AHCI controller (validated by PCI discovery).
    unsafe { core::ptr::read_volatile(address as *const u32) }
}

#[inline]
fn mmio_write(address: usize, value: u32) {
    // SAFETY: see `mmio_read`.
    unsafe { core::ptr::write_volatile(address as *mut u32, value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h2d_fis_identify() {
        let mut fis = [0xAAu8; 64];
        build_h2d_fis(&mut fis, ATA_CMD_IDENTIFY, None, 0, 0);
        assert_eq!(fis[0], 0x27);
        assert_eq!(fis[1], 0x80);
        assert_eq!(fis[2], 0xEC);
        assert_eq!(fis[4..8], [0, 0, 0, 0]);
        assert_eq!(fis[12], 0);
        assert_eq!(fis[13], 0);
        assert!(fis[16..].iter().all(|&b| b == 0));
    }

    #[test]
    fn h2d_fis_read_dma_ext_lba48() {
        let mut fis = [0u8; 64];
        let lba = 0x1234_5678_9ABCu64;
        build_h2d_fis(&mut fis, ATA_CMD_READ_DMA_EXT, Some(lba), 0x0102, 0x40);
        assert_eq!(fis[2], 0x25);
        assert_eq!(fis[4], 0xBC);
        assert_eq!(fis[5], 0x9A);
        assert_eq!(fis[6], 0x78);
        assert_eq!(fis[7], 0x40);
        assert_eq!(fis[8], 0x56);
        assert_eq!(fis[9], 0x34);
        assert_eq!(fis[10], 0x12);
        assert_eq!(fis[12], 0x02);
        assert_eq!(fis[13], 0x01);
    }

    #[test]
    fn command_header_encoding() {
        let header = command_header(5, false, 1, 0x1_2345_6000);
        assert_eq!(header[0], 0x05);
        assert_eq!(header[1], 0);
        assert_eq!(header[2], 1);
        assert_eq!(header[3], 0);
        assert_eq!(
            u64::from_le_bytes(header[8..16].try_into().unwrap()),
            0x1_2345_6000
        );
        let write = command_header(5, true, 0, 0);
        assert_eq!(write[0], 0x45);
    }

    #[test]
    fn prdt_entry_encoding() {
        let entry = prdt_entry(0x1234_5000, 512);
        assert_eq!(
            u64::from_le_bytes(entry[0..8].try_into().unwrap()),
            0x1234_5000
        );
        assert_eq!(u32::from_le_bytes(entry[12..16].try_into().unwrap()), 511);
        let entry = prdt_entry(0, 4096);
        assert_eq!(u32::from_le_bytes(entry[12..16].try_into().unwrap()), 4095);
    }

    #[test]
    fn ssts_decoding() {
        // DET=3, SPD=2 (3 Gb/s), IPM=1 (active)
        let ssts = 3 | (2 << 4) | (1 << 8);
        assert_eq!(ssts_det(ssts), 3);
        assert_eq!(ssts_speed(ssts), 2);
        assert_eq!(det_name(3), "device present, communication established");
        assert_eq!(det_name(0), "no device");
    }

    #[test]
    fn signature_names() {
        assert_eq!(signature_name(SIG_ATA), "SATA drive");
        assert_eq!(signature_name(SIG_ATAPI), "ATAPI drive");
        assert_eq!(signature_name(0x1234_5678), "unknown");
    }

    #[test]
    fn identify_parsing_512() {
        let mut words = [0u16; 256];
        // "QEMU HARDDISK" as ATA words: high byte first.
        let model = b"QEMU HARDDISK";
        for (i, pair) in model.chunks(2).enumerate() {
            let hi = pair[0] as u16;
            let lo = if pair.len() > 1 {
                pair[1] as u16
            } else {
                b' ' as u16
            };
            words[27 + i] = (hi << 8) | lo;
        }
        words[83] = 1 << 10; // LBA48
        words[100] = 0x0020;
        let info = IdentifyInfo::from_words(&words).unwrap();
        assert!(info.lba48);
        assert_eq!(info.sector_size, 512);
        assert_eq!(info.capacity_sectors, 0x20);
        assert_eq!(info.model(), "QEMU HARDDISK");
    }

    #[test]
    fn identify_parsing_4k_and_lba28() {
        let mut words = [0u16; 256];
        words[60] = 0x1000;
        words[61] = 0x2;
        words[106] = 0x5000;
        words[117] = 2048;
        let info = IdentifyInfo::from_words(&words).unwrap();
        assert!(!info.lba48);
        assert_eq!(info.sector_size, 4096);
        assert_eq!(info.capacity_sectors, 0x2_1000);
    }

    #[test]
    fn identify_ignores_invalid_word_106_and_checks_address_width() {
        let mut words = [0u16; 256];
        words[60] = 100;
        words[106] = 0xffff;
        words[117] = 0xffff;
        assert_eq!(IdentifyInfo::from_words(&words).unwrap().sector_size, 512);
        words[61] = 0x1000;
        assert!(IdentifyInfo::from_words(&words).is_err());
    }

    #[test]
    fn read_dma_lba28_uses_the_device_nibble() {
        let mut fis = [0xff; 64];
        build_h2d_fis(&mut fis, ATA_CMD_READ_DMA, Some(0x0abc_def0), 64, 0x40);
        assert_eq!(&fis[4..14], &[0xf0, 0xde, 0xbc, 0x4a, 0, 0, 0, 0, 64, 0]);
    }

    #[test]
    fn identify_rejects_bad_values() {
        let mut words = [0u16; 256];
        assert_eq!(
            IdentifyInfo::from_words(&words),
            Err(AhciError::IdentifyInvalid {
                reason: "zero capacity"
            })
        );
        words[60] = 100;
        words[106] = 0x5000;
        words[117] = 1000; // not a power of two
        assert_eq!(
            IdentifyInfo::from_words(&words),
            Err(AhciError::IdentifyInvalid {
                reason: "bad logical sector size"
            })
        );
    }

    #[test]
    fn dma_layout_alignment() {
        let dma = Dma::new();
        assert_eq!(dma.cmd_list_addr() % 1024, 0);
        assert_eq!(dma.fis_addr() % 256, 0);
        assert_eq!(dma.table_addr() % 128, 0);
        assert_eq!(dma.data_addr() % 4096, 0);
        assert_eq!(dma.data_len(), 32768);
    }
}
