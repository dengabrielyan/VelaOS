//! Native bring-up core for the Intel Wi-Fi 6 AX200 (`8086:2723`).
//!
//! The sequence follows the documented Intel 22000/CNS register flow used by
//! the public Linux `iwlwifi` PCIe transport:
//!
//! 1. controller reset and HW-ready handshake (`CSR_GP_CNTRL`,
//!    `CSR_HW_IF_CONFIG_REG`, `CSR_MBOX_SET_REG`);
//! 2. MAC clock/init wake-up and hardware RF-kill check;
//! 3. context-info DMA preparation with LMAC, UMAC and paging sections;
//! 4. `CSR_CTXT_INFO_BA` handoff and `UREG_CPU_INIT_RUN` start;
//! 5. ALIVE interrupt acknowledgement.
//!
//! This is a bring-up driver, not an association/data-plane driver: it does
//! not scan, store credentials, connect to a network or send frames. All
//! register and DMA access goes through [`MmioBus`] and [`DmaAllocator`], so
//! the code can only run against a platform adapter explicitly handed to it.
//! The default integration uses [`crate::virtual_model`] and never touches a
//! physical radio.

use core::fmt;

use crate::capabilities::{FirmwareRequirement, WlanCapabilities};
use crate::ids::{WlanChip, lookup_pci};
use crate::pci::{PciBar, PciClassKind, PciConfig, driver_command_bits, is_wlan_pci_class};

pub const AX200_VENDOR_ID: u16 = 0x8086;
pub const AX200_DEVICE_ID: u16 = 0x2723;
pub const AX200_FIRMWARE_API: u16 = 77;
pub const AX200_FIRMWARE_PREFIX: &str = "iwlwifi-cc-a0";
pub const AX200_FIRMWARE_FILE: &str = "iwlwifi-cc-a0-77.ucode";

pub const MAX_FIRMWARE_SECTIONS: usize = 16;
pub const MAX_FIRMWARE_SECTION_LEN: usize = 32 * 1024;
pub const CONTEXT_INFO_SIZE: usize = 1792;
pub const CONTEXT_INFO_SIZE_DWORDS: u16 = (CONTEXT_INFO_SIZE / 4) as u16;

// CSR registers (BAR0 offsets).
pub const CSR_HW_IF_CONFIG_REG: u32 = 0x000;
pub const CSR_INT: u32 = 0x008;
pub const CSR_INT_MASK: u32 = 0x00c;
pub const CSR_RESET: u32 = 0x020;
pub const CSR_GP_CNTRL: u32 = 0x024;
pub const CSR_HW_REV: u32 = 0x028;
pub const CSR_CTXT_INFO_BA: u32 = 0x040;
pub const CSR_UCODE_DRV_GP1: u32 = 0x054;
pub const CSR_UCODE_DRV_GP1_CLR: u32 = 0x05c;
pub const CSR_MBOX_SET_REG: u32 = 0x088;

pub const CSR_HW_IF_CONFIG_BIT_NIC_READY: u32 = 0x0040_0000;
pub const CSR_MBOX_SET_OS_ALIVE: u32 = 1 << 5;

pub const CSR_GP_CNTRL_MAC_CLOCK_READY: u32 = 1 << 0;
pub const CSR_GP_CNTRL_INIT_DONE: u32 = 1 << 2;
pub const CSR_GP_CNTRL_MAC_ACCESS_REQ: u32 = 1 << 3;
pub const CSR_GP_CNTRL_GOING_TO_SLEEP: u32 = 1 << 4;
pub const CSR_GP_CNTRL_MAC_INIT: u32 = 1 << 6;
pub const CSR_GP_CNTRL_MAC_STATUS: u32 = 1 << 20;
pub const CSR_GP_CNTRL_BZ_MAC_ACCESS_REQ: u32 = 1 << 21;
pub const CSR_GP_CNTRL_HW_RF_KILL_SW: u32 = 1 << 27;
pub const CSR_GP_CNTRL_SW_RESET: u32 = 1 << 31;
pub const CSR_RESET_FLAG_SW_RESET: u32 = 0x0000_0080;

pub const CSR_INT_BIT_ALIVE: u32 = 1 << 0;
pub const CSR_INT_BIT_SW_ERR: u32 = 1 << 25;
pub const CSR_INT_BIT_FH_TX: u32 = 1 << 27;
pub const CSR_INT_BIT_HW_ERR: u32 = 1 << 29;
pub const CSR_INT_BIT_FH_RX: u32 = 1 << 31;

pub const CSR_UCODE_SW_BIT_RFKILL: u32 = 1 << 1;
pub const CSR_UCODE_DRV_GP1_BIT_CMD_BLOCKED: u32 = 1 << 2;

// Host-bus indirect peripheral-register window.
pub const HBUS_TARG_PRPH_WADDR: u32 = 0x444;
pub const HBUS_TARG_PRPH_WDAT: u32 = 0x44c;
pub const UREG_CPU_INIT_RUN: u32 = 0x00a0_5c44;
pub const PRPH_ADDR_MASK: u32 = 0x00ff_ffff;
pub const PRPH_READY_BITS: u32 = 3 << 24;

// Offsets inside `struct iwl_context_info` (packed, little-endian).
const CTXT_VERSION_MAC_ID: usize = 0x000;
const CTXT_VERSION_SIZE: usize = 0x004;
const CTXT_CONTROL_FLAGS: usize = 0x008;
const CTXT_RBD_FREE: usize = 0x018;
const CTXT_RBD_USED: usize = 0x020;
const CTXT_RBD_STATUS: usize = 0x028;
const CTXT_HCMD_ADDR: usize = 0x030;
const CTXT_HCMD_SIZE: usize = 0x038;
const CTXT_DRAM_UMAC: usize = 0x0c0;
const CTXT_DRAM_LMAC: usize = 0x2c0;
const CTXT_DRAM_VIRTUAL: usize = 0x4c0;

const CTXT_TFD_FORMAT_LONG: u32 = 0x0100;
const CTXT_RB_SIZE_4K: u32 = 4;

const MAX_DMA_BLOCKS: usize = MAX_FIRMWARE_SECTIONS * 3 + 1;

/// Static firmware request returned when the AX200 hardware is ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareRequest {
    pub family: &'static str,
    pub api: u16,
    pub file_name: &'static str,
    pub min_api: u16,
    pub max_api: u16,
}

pub const AX200_FIRMWARE_REQUEST: FirmwareRequest = FirmwareRequest {
    family: AX200_FIRMWARE_PREFIX,
    api: AX200_FIRMWARE_API,
    file_name: AX200_FIRMWARE_FILE,
    min_api: 50,
    max_api: 77,
};

/// Driver-level error. Physical/IO errors stay distinct from firmware policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WlanError {
    NotAx200,
    NotWlanPciClass,
    MissingMmioBar,
    InvalidState,
    ResetTimeout,
    HardwareTimeout,
    RadioBlocked,
    FirmwareTooManySections,
    FirmwareEmptySection,
    FirmwareSectionTooLarge,
    FirmwareMissingLmacOrUmac,
    InvalidFirmwareApi,
    InvalidQueues,
    DmaAllocationFailed,
    DmaBounds,
    FirmwareFault,
}

impl WlanError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotAx200 => "not-intel-ax200",
            Self::NotWlanPciClass => "not-wlan-pci-class",
            Self::MissingMmioBar => "missing-mmio-bar",
            Self::InvalidState => "invalid-state",
            Self::ResetTimeout => "reset-timeout",
            Self::HardwareTimeout => "hardware-timeout",
            Self::RadioBlocked => "radio-blocked",
            Self::FirmwareTooManySections => "too-many-firmware-sections",
            Self::FirmwareEmptySection => "empty-firmware-section",
            Self::FirmwareSectionTooLarge => "firmware-section-too-large",
            Self::FirmwareMissingLmacOrUmac => "firmware-missing-lmac-or-umac",
            Self::InvalidFirmwareApi => "unsupported-firmware-api",
            Self::InvalidQueues => "invalid-boot-queues",
            Self::DmaAllocationFailed => "dma-allocation-failed",
            Self::DmaBounds => "dma-bounds",
            Self::FirmwareFault => "firmware-fault",
        }
    }
}

impl fmt::Display for WlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Observable availability state reported to the kernel and system properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WlanState {
    /// PCI identity and BAR decoded, nothing written to hardware yet.
    Detected,
    /// Reset, MAC init and RF-kill checks completed, waiting for firmware.
    FirmwareRequired,
    /// Firmware context-info DMA has been submitted to hardware.
    FirmwareLoaded,
    /// Firmware raised ALIVE; no scanning, association or data plane exists.
    FirmwareBooted,
    /// Hardware RF-kill switch is asserted; firmware was not started.
    RadioBlocked,
    Error(WlanError),
}

impl WlanState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Detected => "detected",
            Self::FirmwareRequired => "firmware-required",
            Self::FirmwareLoaded => "firmware-loaded",
            Self::FirmwareBooted => "firmware-booted",
            Self::RadioBlocked => "radio-blocked",
            Self::Error(_) => "driver-error",
        }
    }

    pub const fn firmware_status(self) -> FirmwareStatus {
        match self {
            Self::Detected => FirmwareStatus::NotRequested,
            Self::FirmwareRequired => FirmwareStatus::Required,
            Self::FirmwareLoaded => FirmwareStatus::Loaded,
            Self::FirmwareBooted => FirmwareStatus::Booted,
            Self::RadioBlocked => FirmwareStatus::RadioBlocked,
            Self::Error(_) => FirmwareStatus::Failed,
        }
    }

    /// Even `FirmwareBooted` is not a connected/usable WLAN: station
    /// association and data-plane commands are outside this bring-up scope.
    pub const fn association_ready(self) -> bool {
        false
    }
}

impl fmt::Display for WlanState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Error(error) => write!(f, "error({})", error.as_str()),
            other => f.write_str(other.as_str()),
        }
    }
}

/// Coarse firmware state for UI/system property snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareStatus {
    NotRequested,
    Required,
    Loaded,
    Booted,
    RadioBlocked,
    Failed,
}

impl FirmwareStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotRequested => "not requested",
            Self::Required => "firmware required",
            Self::Loaded => "firmware handed to MAC",
            Self::Booted => "firmware booted",
            Self::RadioBlocked => "not started (RF-kill)",
            Self::Failed => "firmware loading failed",
        }
    }
}

/// One firmware image section loaded through context-info DRAM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareSection<'a> {
    /// MAC SRAM/DRAM offset encoded by the `.ucode` TLV section.
    pub address: u32,
    pub data: &'a [u8],
}

/// Parsed runtime image separated into the CPU1 (LMAC), CPU2 (UMAC) and
/// paging section lists expected by 22000-family context-info boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirmwareImage<'a> {
    pub api_version: u16,
    pub lmac: &'a [FirmwareSection<'a>],
    pub umac: &'a [FirmwareSection<'a>],
    pub paging: &'a [FirmwareSection<'a>],
}

impl<'a> FirmwareImage<'a> {
    pub const fn new(
        api_version: u16,
        lmac: &'a [FirmwareSection<'a>],
        umac: &'a [FirmwareSection<'a>],
        paging: &'a [FirmwareSection<'a>],
    ) -> Self {
        Self {
            api_version,
            lmac,
            umac,
            paging,
        }
    }

    pub fn validate(&self) -> Result<(), WlanError> {
        if self.lmac.is_empty() || self.umac.is_empty() {
            return Err(WlanError::FirmwareMissingLmacOrUmac);
        }
        validate_sections(self.lmac)?;
        validate_sections(self.umac)?;
        if self.paging.len() > MAX_FIRMWARE_SECTIONS {
            return Err(WlanError::FirmwareTooManySections);
        }
        validate_sections(self.paging)?;
        Ok(())
    }

    pub fn section_count(&self) -> usize {
        self.lmac.len() + self.umac.len() + self.paging.len()
    }
}

fn validate_sections(sections: &[FirmwareSection<'_>]) -> Result<(), WlanError> {
    if sections.len() > MAX_FIRMWARE_SECTIONS {
        return Err(WlanError::FirmwareTooManySections);
    }
    for section in sections {
        if section.data.is_empty() {
            return Err(WlanError::FirmwareEmptySection);
        }
        if section.data.len() > MAX_FIRMWARE_SECTION_LEN {
            return Err(WlanError::FirmwareSectionTooLarge);
        }
    }
    Ok(())
}

/// Host queue addresses that must already exist before context-info boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootQueues {
    pub rx_free_rbds: u64,
    pub rx_used_rbds: u64,
    pub rx_status: u64,
    pub cmd_queue: u64,
    /// `ilog2(entries) - 3`, stored in the context-info command header.
    pub cmd_queue_size: u8,
    /// Default RX queue length; AX200 uses 2048.
    pub num_rbds: u16,
}

impl BootQueues {
    pub const fn default_ax200(
        rx_free_rbds: u64,
        rx_used_rbds: u64,
        rx_status: u64,
        cmd_queue: u64,
    ) -> Self {
        Self {
            rx_free_rbds,
            rx_used_rbds,
            rx_status,
            cmd_queue,
            cmd_queue_size: 2,
            num_rbds: 2048,
        }
    }

    pub fn validate(&self) -> Result<(), WlanError> {
        if self.rx_free_rbds == 0
            || self.rx_used_rbds == 0
            || self.rx_status == 0
            || self.cmd_queue == 0
            || !self.num_rbds.is_power_of_two()
            || self.num_rbds < 64
            || self.num_rbds > 4096
            || self.cmd_queue_size > 8
        {
            return Err(WlanError::InvalidQueues);
        }
        Ok(())
    }

    pub const fn rx_cb_exponent(&self) -> u32 {
        self.num_rbds.trailing_zeros()
    }
}

/// 32-bit MMIO access used by the driver. No implementation exists in this
/// crate for physical hardware; the kernel or virtual model provides one.
pub trait MmioBus {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
    fn delay_us(&mut self, microseconds: u32);
}

/// Coherent DMA block returned by [`DmaAllocator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBlock {
    pub phys: u64,
    pub len: u32,
    /// Allocator-private handle passed back unchanged to `write`/`free`.
    pub cookie: u64,
}

/// Coherent DMA allocator seam. The virtual model implements this in memory;
/// a kernel adapter can back it with its frame allocator.
pub trait DmaAllocator {
    fn alloc(&mut self, len: usize) -> Result<DmaBlock, WlanError>;
    fn write(&mut self, block: DmaBlock, offset: usize, data: &[u8]) -> Result<(), WlanError>;
    fn free(&mut self, block: DmaBlock);
}

/// AX200 bring-up state and owned DMA blocks.
pub struct Ax200Driver {
    pci_command_original: u16,
    bar0_base: u64,
    state: WlanState,
    hw_rev: u32,
    radio_blocked: bool,
    blocks: [Option<DmaBlock>; MAX_DMA_BLOCKS],
    block_count: usize,
    firmware_api: Option<u16>,
}

impl Ax200Driver {
    /// Validate a PCI config snapshot and decode BAR0. No hardware is touched.
    pub fn probe(config: &PciConfig) -> Result<Self, WlanError> {
        if config.vendor_id() != AX200_VENDOR_ID || config.device_id() != AX200_DEVICE_ID {
            return Err(WlanError::NotAx200);
        }
        if !config.is_endpoint()
            || !is_wlan_pci_class(config.base_class(), config.subclass(), config.prog_if())
        {
            return Err(WlanError::NotWlanPciClass);
        }
        let bar0 = config.bar(0).ok_or(WlanError::MissingMmioBar)?;
        let base = match bar0 {
            PciBar::Memory32 { base, .. } => base as u64,
            PciBar::Memory64 { base, .. } => base,
            _ => return Err(WlanError::MissingMmioBar),
        };
        if base == 0 || base & 0x0f != 0 {
            return Err(WlanError::MissingMmioBar);
        }
        Ok(Self {
            pci_command_original: config.command(),
            bar0_base: base,
            state: WlanState::Detected,
            hw_rev: 0,
            radio_blocked: false,
            blocks: [None; MAX_DMA_BLOCKS],
            block_count: 0,
            firmware_api: None,
        })
    }

    pub const fn state(&self) -> WlanState {
        self.state
    }

    pub const fn bar0_base(&self) -> u64 {
        self.bar0_base
    }

    pub const fn hardware_revision(&self) -> u32 {
        self.hw_rev
    }

    pub const fn radio_blocked(&self) -> bool {
        self.radio_blocked
    }

    pub const fn firmware_api(&self) -> Option<u16> {
        self.firmware_api
    }

    pub const fn allocated_dma_blocks(&self) -> usize {
        self.block_count
    }

    /// PCI command bits to apply in the platform adapter before MMIO access.
    pub const fn required_pci_command(&self) -> u16 {
        driver_command_bits(self.pci_command_original)
    }

    pub const fn firmware_request(&self) -> Option<FirmwareRequest> {
        match self.state {
            WlanState::FirmwareRequired => Some(AX200_FIRMWARE_REQUEST),
            _ => None,
        }
    }

    /// Run reset, card-ready, MAC wake and RF-kill checks. Returns the new
    /// availability state; failures are also recorded in `state()`.
    pub fn initialize(&mut self, mmio: &mut dyn MmioBus) -> WlanState {
        match self.initialize_inner(mmio) {
            Ok(state) => {
                self.state = state;
                state
            }
            Err(error) => {
                self.state = WlanState::Error(error);
                self.state
            }
        }
    }

    fn initialize_inner(&mut self, mmio: &mut dyn MmioBus) -> Result<WlanState, WlanError> {
        // AX200 (22000 family, before Bz/AX210) uses CSR_RESET.SW_RESET;
        // GP_CNTRL.SW_RESET is reserved for the later Bz flow.
        let reset = mmio.read32(CSR_RESET);
        mmio.write32(CSR_RESET, reset | CSR_RESET_FLAG_SW_RESET);
        mmio.delay_us(5_000);

        // Card-ready/ownership handshake. The model claims readiness once
        // NIC_READY is written; real hardware may already have it set.
        let hw_if = mmio.read32(CSR_HW_IF_CONFIG_REG);
        mmio.write32(CSR_HW_IF_CONFIG_REG, hw_if | CSR_HW_IF_CONFIG_BIT_NIC_READY);
        if !poll_set(
            mmio,
            CSR_HW_IF_CONFIG_REG,
            CSR_HW_IF_CONFIG_BIT_NIC_READY,
            100,
        ) {
            return Err(WlanError::HardwareTimeout);
        }
        let mbox = mmio.read32(CSR_MBOX_SET_REG);
        mmio.write32(CSR_MBOX_SET_REG, mbox | CSR_MBOX_SET_OS_ALIVE);

        // AX200 MAC initialization: set INIT_DONE and wait for the MAC clock.
        // (Bz/AX210 uses MAC_CLOCK_READY|MAC_INIT and MAC_STATUS instead.)
        let gp = mmio.read32(CSR_GP_CNTRL);
        mmio.write32(CSR_GP_CNTRL, gp | CSR_GP_CNTRL_INIT_DONE);
        if !poll_set(mmio, CSR_GP_CNTRL, CSR_GP_CNTRL_MAC_CLOCK_READY, 100) {
            return Err(WlanError::HardwareTimeout);
        }

        self.hw_rev = mmio.read32(CSR_HW_REV);

        if mmio.read32(CSR_GP_CNTRL) & CSR_GP_CNTRL_HW_RF_KILL_SW != 0 {
            self.radio_blocked = true;
            return Ok(WlanState::RadioBlocked);
        }
        self.radio_blocked = false;

        // Acknowledge firmware handshake and arm only ALIVE/FH_RX before
        // handing context info to the MAC.
        mmio.write32(
            CSR_UCODE_DRV_GP1_CLR,
            CSR_UCODE_SW_BIT_RFKILL | CSR_UCODE_DRV_GP1_BIT_CMD_BLOCKED,
        );
        mmio.write32(CSR_INT, 0xffff_ffff);
        mmio.write32(CSR_INT_MASK, CSR_INT_BIT_FH_RX | CSR_INT_BIT_ALIVE);
        Ok(WlanState::FirmwareRequired)
    }

    /// Validate and submit an AX200 firmware image using self-init context
    /// info. `queues` point at pre-allocated host RX/command rings.
    pub fn load_firmware(
        &mut self,
        image: &FirmwareImage<'_>,
        queues: BootQueues,
        mmio: &mut dyn MmioBus,
        dma: &mut dyn DmaAllocator,
    ) -> Result<(), WlanError> {
        if self.state == WlanState::RadioBlocked {
            return Err(WlanError::RadioBlocked);
        }
        if self.state != WlanState::FirmwareRequired {
            return Err(WlanError::InvalidState);
        }
        image.validate()?;
        if image.api_version < AX200_FIRMWARE_REQUEST.min_api
            || image.api_version > AX200_FIRMWARE_REQUEST.max_api
        {
            return Err(WlanError::InvalidFirmwareApi);
        }
        queues.validate()?;

        self.release_blocks(dma);
        let result = self.submit_context_info(image, queues, mmio, dma);
        if let Err(error) = result {
            self.release_blocks(dma);
            self.state = WlanState::Error(error);
        } else {
            self.firmware_api = Some(image.api_version);
            self.state = WlanState::FirmwareLoaded;
        }
        result
    }

    fn submit_context_info(
        &mut self,
        image: &FirmwareImage<'_>,
        queues: BootQueues,
        mmio: &mut dyn MmioBus,
        dma: &mut dyn DmaAllocator,
    ) -> Result<(), WlanError> {
        let mut lmac_addr = [0u64; MAX_FIRMWARE_SECTIONS];
        let mut umac_addr = [0u64; MAX_FIRMWARE_SECTIONS];
        let mut paging_addr = [0u64; MAX_FIRMWARE_SECTIONS];

        self.allocate_sections(image.lmac, &mut lmac_addr, dma)?;
        self.allocate_sections(image.umac, &mut umac_addr, dma)?;
        self.allocate_sections(image.paging, &mut paging_addr, dma)?;

        let mut context = [0u8; CONTEXT_INFO_SIZE];
        put16(&mut context, CTXT_VERSION_MAC_ID, self.hw_rev as u16);
        put16(&mut context, 0x002, 0);
        put16(&mut context, CTXT_VERSION_SIZE, CONTEXT_INFO_SIZE_DWORDS);
        let control_flags =
            CTXT_TFD_FORMAT_LONG | ((queues.rx_cb_exponent() & 0x0f) << 4) | (CTXT_RB_SIZE_4K << 9);
        put32(&mut context, CTXT_CONTROL_FLAGS, control_flags);
        put64(&mut context, CTXT_RBD_FREE, queues.rx_free_rbds);
        put64(&mut context, CTXT_RBD_USED, queues.rx_used_rbds);
        put64(&mut context, CTXT_RBD_STATUS, queues.rx_status);
        put64(&mut context, CTXT_HCMD_ADDR, queues.cmd_queue);
        context[CTXT_HCMD_SIZE] = queues.cmd_queue_size;

        for (index, address) in lmac_addr[..image.lmac.len()].iter().enumerate() {
            put64(&mut context, CTXT_DRAM_LMAC + index * 8, *address);
        }
        for (index, address) in umac_addr[..image.umac.len()].iter().enumerate() {
            put64(&mut context, CTXT_DRAM_UMAC + index * 8, *address);
        }
        for (index, address) in paging_addr[..image.paging.len()].iter().enumerate() {
            put64(&mut context, CTXT_DRAM_VIRTUAL + index * 8, *address);
        }

        let context_block = self.allocate(dma, CONTEXT_INFO_SIZE)?;
        dma.write(context_block, 0, &context)?;

        // 64-bit CSR_CTXT_INFO_BA is accessed as two adjacent 32-bit writes.
        mmio.write32(CSR_CTXT_INFO_BA, context_block.phys as u32);
        mmio.write32(CSR_CTXT_INFO_BA + 4, (context_block.phys >> 32) as u32);

        // Kick the embedded CPU after context-info DMA is visible. The host
        // bus indirect window needs an active MAC clock request on AX200.
        if !grab_nic_access(mmio) {
            return Err(WlanError::HardwareTimeout);
        }
        write_prph_unlocked(mmio, UREG_CPU_INIT_RUN, 1);
        release_nic_access(mmio);
        Ok(())
    }

    fn allocate_sections(
        &mut self,
        sections: &[FirmwareSection<'_>],
        addresses: &mut [u64; MAX_FIRMWARE_SECTIONS],
        dma: &mut dyn DmaAllocator,
    ) -> Result<(), WlanError> {
        for (index, section) in sections.iter().enumerate() {
            let block = self.allocate(dma, section.data.len())?;
            dma.write(block, 0, section.data)?;
            addresses[index] = block.phys;
        }
        Ok(())
    }

    fn allocate(&mut self, dma: &mut dyn DmaAllocator, len: usize) -> Result<DmaBlock, WlanError> {
        if self.block_count >= MAX_DMA_BLOCKS {
            return Err(WlanError::DmaAllocationFailed);
        }
        let block = dma.alloc(len)?;
        self.blocks[self.block_count] = Some(block);
        self.block_count += 1;
        Ok(block)
    }

    /// Poll the ALIVE interrupt once. Pending returns `Ok(false)`.
    pub fn poll_alive(&mut self, mmio: &mut dyn MmioBus) -> Result<bool, WlanError> {
        match self.state {
            WlanState::FirmwareBooted => return Ok(true),
            WlanState::FirmwareLoaded => {}
            _ => return Err(WlanError::InvalidState),
        }
        let int = mmio.read32(CSR_INT);
        if int & (CSR_INT_BIT_SW_ERR | CSR_INT_BIT_HW_ERR) != 0 {
            mmio.write32(CSR_INT, int);
            self.state = WlanState::Error(WlanError::FirmwareFault);
            return Err(WlanError::FirmwareFault);
        }
        if int & CSR_INT_BIT_ALIVE != 0 {
            mmio.write32(CSR_INT, CSR_INT_BIT_ALIVE);
            self.state = WlanState::FirmwareBooted;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Bounded ALIVE wait with a 100 us polling slice. The caller has already
    /// completed all setup and can also call [`Self::poll_alive`] from a
    /// cooperative event loop instead.
    pub fn wait_alive(&mut self, mmio: &mut dyn MmioBus, iterations: u32) -> WlanState {
        for _ in 0..iterations {
            match self.poll_alive(mmio) {
                Ok(true) => return self.state,
                Ok(false) => mmio.delay_us(100),
                Err(_) => return self.state,
            }
        }
        self.state
    }

    /// Reset the controller and free all firmware/context DMA blocks.
    pub fn teardown(&mut self, mmio: &mut dyn MmioBus, dma: &mut dyn DmaAllocator) {
        let reset = mmio.read32(CSR_RESET);
        mmio.write32(CSR_RESET, reset | CSR_RESET_FLAG_SW_RESET);
        mmio.delay_us(5_000);
        self.release_blocks(dma);
        self.firmware_api = None;
        self.radio_blocked = false;
        self.state = WlanState::Detected;
    }

    /// Free submitted DMA blocks while leaving the state unchanged.
    pub fn release_firmware_dma(&mut self, dma: &mut dyn DmaAllocator) {
        self.release_blocks(dma);
    }

    fn release_blocks(&mut self, dma: &mut dyn DmaAllocator) {
        for slot in self.blocks[..self.block_count].iter_mut() {
            if let Some(block) = slot.take() {
                dma.free(block);
            }
        }
        self.block_count = 0;
    }
}

fn poll_set(mmio: &mut dyn MmioBus, offset: u32, mask: u32, iterations: u32) -> bool {
    for _ in 0..iterations {
        if mmio.read32(offset) & mask == mask {
            return true;
        }
        mmio.delay_us(50);
    }
    false
}

fn clock_ready(mmio: &mut dyn MmioBus) -> bool {
    let gp = mmio.read32(CSR_GP_CNTRL);
    gp & CSR_GP_CNTRL_MAC_CLOCK_READY != 0 && gp & CSR_GP_CNTRL_GOING_TO_SLEEP == 0
}

fn grab_nic_access(mmio: &mut dyn MmioBus) -> bool {
    let gp = mmio.read32(CSR_GP_CNTRL);
    mmio.write32(CSR_GP_CNTRL, gp | CSR_GP_CNTRL_MAC_ACCESS_REQ);
    for _ in 0..100 {
        if clock_ready(mmio) {
            return true;
        }
        mmio.delay_us(50);
    }
    false
}

fn release_nic_access(mmio: &mut dyn MmioBus) {
    let gp = mmio.read32(CSR_GP_CNTRL);
    mmio.write32(CSR_GP_CNTRL, gp & !CSR_GP_CNTRL_MAC_ACCESS_REQ);
}

fn write_prph_unlocked(mmio: &mut dyn MmioBus, address: u32, value: u32) {
    mmio.write32(
        HBUS_TARG_PRPH_WADDR,
        (address & PRPH_ADDR_MASK) | PRPH_READY_BITS,
    );
    mmio.write32(HBUS_TARG_PRPH_WDAT, value);
}

fn put16(buffer: &mut [u8], offset: usize, value: u16) {
    buffer[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(buffer: &mut [u8], offset: usize, value: u64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// Full static description of the one native bring-up target.
pub const AX200_CHIP: WlanChip = WlanChip::IntelAx200;
pub const AX200_CAPABILITIES: WlanCapabilities = WlanChip::IntelAx200.capabilities();
pub const AX200_FIRMWARE_REQUIREMENT: FirmwareRequirement = WlanChip::IntelAx200.firmware();

/// Convenience lookup result for a PCI config snapshot.
pub const fn is_ax200_id(vendor: u16, device: u16) -> bool {
    vendor == AX200_VENDOR_ID && device == AX200_DEVICE_ID
}

/// Return the known chip if the snapshot is at least class-compatible.
pub fn classify_ax200(config: &PciConfig) -> Result<WlanChip, WlanError> {
    if let Some(chip) = lookup_pci(config.vendor_id(), config.device_id()) {
        if chip == WlanChip::IntelAx200 {
            return Ok(chip);
        }
    }
    Err(WlanError::NotAx200)
}

/// State helper for callers that only have a class-kind value.
pub const fn class_is_wlan(kind: PciClassKind) -> bool {
    !matches!(kind, PciClassKind::NotWlan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_ax200_config() -> PciConfig {
        let mut bytes = [0u8; 256];
        bytes[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
        bytes[0x0a] = 0x80;
        bytes[0x0b] = 0x02;
        bytes[0x10..0x14].copy_from_slice(&0xf000_0000u32.to_le_bytes());
        PciConfig::from_bytes(bytes)
    }

    #[test]
    fn probe_validates_id_class_and_memory_bar() {
        let driver = Ax200Driver::probe(&minimal_ax200_config()).unwrap();
        assert_eq!(driver.state(), WlanState::Detected);
        assert_eq!(driver.bar0_base(), 0xf000_0000);
        assert_eq!(driver.firmware_request(), None);

        let mut wrong_class = [0u8; 256];
        wrong_class[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
        wrong_class[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
        wrong_class[0x10..0x14].copy_from_slice(&0xf000_0000u32.to_le_bytes());
        assert_eq!(
            Ax200Driver::probe(&PciConfig::from_bytes(wrong_class)).err(),
            Some(WlanError::NotWlanPciClass)
        );

        let mut no_bar = [0u8; 256];
        no_bar[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
        no_bar[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
        no_bar[0x0a] = 0x80;
        no_bar[0x0b] = 0x02;
        assert_eq!(
            Ax200Driver::probe(&PciConfig::from_bytes(no_bar)).err(),
            Some(WlanError::MissingMmioBar)
        );
    }

    #[test]
    fn firmware_image_limits_are_enforced() {
        let data = [0x5a; 8];
        let lmac = [FirmwareSection {
            address: 0x1000,
            data: &data,
        }];
        let image = FirmwareImage::new(77, &lmac, &lmac, &[]);
        assert_eq!(image.validate(), Ok(()));
        assert_eq!(image.section_count(), 2);

        let missing = FirmwareImage::new(77, &[], &lmac, &[]);
        assert_eq!(
            missing.validate(),
            Err(WlanError::FirmwareMissingLmacOrUmac)
        );

        let empty = [FirmwareSection {
            address: 0x1000,
            data: &[],
        }];
        assert_eq!(
            FirmwareImage::new(77, &empty, &lmac, &[]).validate(),
            Err(WlanError::FirmwareEmptySection)
        );

        let too_large = [0u8; MAX_FIRMWARE_SECTION_LEN + 1];
        let big = [FirmwareSection {
            address: 0x1000,
            data: &too_large,
        }];
        assert_eq!(
            FirmwareImage::new(77, &big, &lmac, &[]).validate(),
            Err(WlanError::FirmwareSectionTooLarge)
        );
    }

    #[test]
    fn boot_queue_validation_and_control_inputs() {
        let queues = BootQueues::default_ax200(1, 2, 3, 4);
        assert_eq!(queues.validate(), Ok(()));
        assert_eq!(queues.rx_cb_exponent(), 11);
        let bad = BootQueues {
            cmd_queue: 0,
            ..queues
        };
        assert_eq!(bad.validate(), Err(WlanError::InvalidQueues));
        let bad_rbds = BootQueues {
            num_rbds: 1000,
            ..queues
        };
        assert_eq!(bad_rbds.validate(), Err(WlanError::InvalidQueues));
    }

    #[test]
    fn request_and_states_do_not_claim_association() {
        assert!(!WlanState::FirmwareBooted.association_ready());
        assert_eq!(
            WlanState::FirmwareRequired.firmware_status(),
            FirmwareStatus::Required
        );
        assert_eq!(
            WlanState::Error(WlanError::ResetTimeout).to_string(),
            "error(reset-timeout)"
        );
        assert_eq!(AX200_FIRMWARE_REQUEST.file_name, "iwlwifi-cc-a0-77.ucode");
        assert!(is_ax200_id(0x8086, 0x2723));
    }
}
