//! Deterministic synthetic AX200 PCI, DMA and USB fixtures.
//!
//! This is the only hardware-shaped model wired into RustOS QEMU at boot.
//! It never touches physical PCI configuration space or a radio. Tests use it
//! to exercise the real driver state machine end to end: synthetic PCI config
//! -> reset/init -> firmware request -> context-info DMA -> CPU start ->
//! ALIVE -> teardown. It also checks RF-kill, DMA failure rollback and the
//! distinction between guest Ethernet-over-host-Wi-Fi and a WLAN adapter.

use core::fmt;

use crate::driver::{
    AX200_FIRMWARE_REQUEST, Ax200Driver, BootQueues, CONTEXT_INFO_SIZE, CSR_CTXT_INFO_BA,
    CSR_GP_CNTRL, CSR_GP_CNTRL_HW_RF_KILL_SW, CSR_GP_CNTRL_INIT_DONE, CSR_GP_CNTRL_MAC_ACCESS_REQ,
    CSR_GP_CNTRL_MAC_CLOCK_READY, CSR_HW_IF_CONFIG_BIT_NIC_READY, CSR_HW_IF_CONFIG_REG, CSR_HW_REV,
    CSR_INT, CSR_INT_BIT_ALIVE, CSR_INT_BIT_SW_ERR, CSR_INT_MASK, CSR_MBOX_SET_REG, CSR_RESET,
    CSR_RESET_FLAG_SW_RESET, CSR_UCODE_DRV_GP1_CLR, DmaAllocator, DmaBlock, FirmwareImage,
    FirmwareSection, HBUS_TARG_PRPH_WADDR, HBUS_TARG_PRPH_WDAT, MmioBus, UREG_CPU_INIT_RUN,
    WlanError, WlanState,
};
use crate::ids::{WlanChip, lookup_usb};
use crate::control::{
    Band, BssEntry, ConnectProgress, ConnectState, ControlAvailability, ControlBackend,
    ControlError, DiscoveryState, ScanProgress, ScanState, ScanTable, Security, Ssid,
    WlanController, WlanLinkSnapshot,
};
use crate::inventory::WlanInventory;
use crate::pci::{PciAddress, PciConfig};
use crate::properties::{EthernetCarrier, EthernetProperty, NetworkProperties};
use crate::usb::parse_wlan_usb;

const CSR_CTXT_INFO_BA_HI: u32 = CSR_CTXT_INFO_BA + 4;

pub const MODEL_BAR0: u64 = 0xfe00_0000;
pub const MODEL_HW_REV: u32 = 0x0000_0360;
pub const MODEL_DMA_BASE: u64 = 0x8000_0000;
pub const MODEL_DMA_SIZE: usize = 8 * 1024;
pub const MAX_MODEL_ALLOCS: usize = 24;
pub const MODEL_PCI_ADDRESS: PciAddress = PciAddress::new(0, 12, 0);

const MODEL_QUEUES: BootQueues =
    BootQueues::default_ax200(0x9000_1000, 0x9000_2000, 0x9000_3000, 0x9000_4000);

/// Synthetic PCI configuration snapshot for an Intel AX200 (`8086:2723`,
/// class `02.80.00`, memory BAR0, PCIe Gen2 x1 + MSI capabilities).
pub fn synthetic_ax200_pci_config() -> PciConfig {
    let mut bytes = [0u8; 256];
    bytes[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
    bytes[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
    bytes[4..6].copy_from_slice(&0x0006u16.to_le_bytes()); // memory + bus master
    bytes[6..8].copy_from_slice(&0x0010u16.to_le_bytes()); // capabilities list
    bytes[0x08] = 0x1a;
    bytes[0x09] = 0x00;
    bytes[0x0a] = 0x80;
    bytes[0x0b] = 0x02;
    bytes[0x0e] = 0x00;
    bytes[0x10..0x14].copy_from_slice(&(MODEL_BAR0 as u32).to_le_bytes());
    bytes[0x2c..0x2e].copy_from_slice(&0x8086u16.to_le_bytes());
    bytes[0x2e..0x30].copy_from_slice(&0x0084u16.to_le_bytes());
    bytes[0x34] = 0x40;
    // PCI Express capability at 0x40.
    bytes[0x40] = 0x10;
    bytes[0x41] = 0x70;
    bytes[0x42..0x44].copy_from_slice(&0x0002u16.to_le_bytes()); // endpoint, v2
    bytes[0x4c..0x50].copy_from_slice(&2u32.to_le_bytes()); // max Gen2 x1
    bytes[0x52..0x54].copy_from_slice(&2u16.to_le_bytes()); // current Gen2 x1
    // MSI capability at 0x70.
    bytes[0x70] = 0x05;
    bytes[0x71] = 0x00;
    PciConfig::from_bytes(bytes)
}

/// Register-level synthetic AX200 model implementing [`MmioBus`].
#[derive(Clone, Debug)]
pub struct SyntheticMmio {
    rfkill: bool,
    hw_ready_fail: bool,
    fail_cpu_init: bool,
    reset_pending: bool,
    gp_cntrl: u32,
    hw_if_config: u32,
    mbox_set: u32,
    gp1_clr: u32,
    int_status: u32,
    int_mask: u32,
    hw_rev: u32,
    prph_addr: u32,
    ctxt_lo: u32,
    ctxt_hi: u32,
    cpu_init_run: u32,
    init_runs: u32,
    alive_raises: u32,
    reset_count: u32,
    boot_fault: bool,
}

impl Default for SyntheticMmio {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticMmio {
    pub const fn new() -> Self {
        Self {
            rfkill: false,
            hw_ready_fail: false,
            fail_cpu_init: false,
            reset_pending: false,
            gp_cntrl: 0,
            hw_if_config: 0,
            mbox_set: 0,
            gp1_clr: 0,
            int_status: 0,
            int_mask: 0,
            hw_rev: MODEL_HW_REV,
            prph_addr: 0,
            ctxt_lo: 0,
            ctxt_hi: 0,
            cpu_init_run: 0,
            init_runs: 0,
            alive_raises: 0,
            reset_count: 0,
            boot_fault: false,
        }
    }

    pub fn set_rfkill(&mut self, blocked: bool) {
        self.rfkill = blocked;
    }

    pub fn set_hw_ready_fail(&mut self, fail: bool) {
        self.hw_ready_fail = fail;
    }

    pub fn set_fail_cpu_init(&mut self, fail: bool) {
        self.fail_cpu_init = fail;
    }

    pub const fn context_info_addr(&self) -> Option<u64> {
        let address = ((self.ctxt_hi as u64) << 32) | self.ctxt_lo as u64;
        if address == 0 { None } else { Some(address) }
    }

    pub const fn init_runs(&self) -> u32 {
        self.init_runs
    }

    pub const fn alive_raises(&self) -> u32 {
        self.alive_raises
    }

    pub const fn reset_count(&self) -> u32 {
        self.reset_count
    }

    pub const fn boot_fault(&self) -> bool {
        self.boot_fault
    }

    pub const fn cpu_init_run(&self) -> u32 {
        self.cpu_init_run
    }

    pub const fn interrupt_status(&self) -> u32 {
        self.int_status
    }

    pub const fn interrupt_mask(&self) -> u32 {
        self.int_mask
    }

    pub const fn hw_rev(&self) -> u32 {
        self.hw_rev
    }

    fn perform_sw_reset(&mut self) {
        self.reset_count = self.reset_count.saturating_add(1);
        self.reset_pending = true;
        self.gp_cntrl = 0;
        self.hw_if_config = 0;
        self.mbox_set = 0;
        self.gp1_clr = 0;
        self.int_status = 0;
        self.int_mask = 0;
        self.prph_addr = 0;
        self.ctxt_lo = 0;
        self.ctxt_hi = 0;
        self.cpu_init_run = 0;
        self.boot_fault = false;
    }
}

impl MmioBus for SyntheticMmio {
    fn read32(&mut self, offset: u32) -> u32 {
        match offset {
            CSR_GP_CNTRL => {
                if self.rfkill {
                    self.gp_cntrl | CSR_GP_CNTRL_HW_RF_KILL_SW
                } else {
                    self.gp_cntrl & !CSR_GP_CNTRL_HW_RF_KILL_SW
                }
            }
            CSR_HW_IF_CONFIG_REG => self.hw_if_config,
            CSR_RESET => {
                if self.reset_pending {
                    CSR_RESET_FLAG_SW_RESET
                } else {
                    0
                }
            }
            CSR_MBOX_SET_REG => self.mbox_set,
            CSR_INT => self.int_status,
            CSR_INT_MASK => self.int_mask,
            CSR_HW_REV => self.hw_rev,
            CSR_UCODE_DRV_GP1_CLR => self.gp1_clr,
            CSR_CTXT_INFO_BA => self.ctxt_lo,
            CSR_CTXT_INFO_BA_HI => self.ctxt_hi,
            _ => 0,
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        match offset {
            CSR_GP_CNTRL => {
                self.gp_cntrl = value & !CSR_GP_CNTRL_HW_RF_KILL_SW;
                if value
                    & (CSR_GP_CNTRL_MAC_ACCESS_REQ
                        | CSR_GP_CNTRL_INIT_DONE
                        | CSR_GP_CNTRL_MAC_CLOCK_READY)
                    != 0
                {
                    // AX200 reports MAC_CLOCK_READY once MAC access or
                    // INIT_DONE has been requested.
                    self.gp_cntrl |= CSR_GP_CNTRL_MAC_CLOCK_READY;
                }
            }
            CSR_RESET => {
                if value & CSR_RESET_FLAG_SW_RESET != 0 {
                    self.perform_sw_reset();
                }
            }
            CSR_HW_IF_CONFIG_REG => {
                self.hw_if_config = if self.hw_ready_fail {
                    value & !CSR_HW_IF_CONFIG_BIT_NIC_READY
                } else {
                    value
                };
            }
            CSR_MBOX_SET_REG => self.mbox_set = value,
            CSR_INT => self.int_status &= !value,
            CSR_INT_MASK => self.int_mask = value,
            CSR_UCODE_DRV_GP1_CLR => self.gp1_clr = value,
            CSR_CTXT_INFO_BA => self.ctxt_lo = value,
            CSR_CTXT_INFO_BA_HI => self.ctxt_hi = value,
            HBUS_TARG_PRPH_WADDR => self.prph_addr = value,
            HBUS_TARG_PRPH_WDAT => {
                let address = self.prph_addr & 0x00ff_ffff;
                if address == UREG_CPU_INIT_RUN && value == 1 {
                    self.init_runs = self.init_runs.saturating_add(1);
                    let context_ready = self.ctxt_lo != 0 || self.ctxt_hi != 0;
                    if self.fail_cpu_init || !context_ready {
                        self.boot_fault = true;
                        self.int_status |= CSR_INT_BIT_SW_ERR;
                    } else {
                        self.cpu_init_run = 1;
                        self.alive_raises = self.alive_raises.saturating_add(1);
                        self.int_status |= CSR_INT_BIT_ALIVE;
                    }
                }
            }
            _ => {}
        }
    }

    fn delay_us(&mut self, microseconds: u32) {
        if self.reset_pending && microseconds >= 1_000 {
            self.reset_pending = false;
            self.gp_cntrl = 0;
        }
    }
}

/// Bump-pointer synthetic coherent DMA allocator implementing
/// [`DmaAllocator`]. Freed blocks are counted; memory is never reused.
pub struct SyntheticDma {
    memory: [u8; MODEL_DMA_SIZE],
    next: usize,
    allocations: usize,
    frees: usize,
    live_allocations: usize,
    live_bytes: usize,
    live: [bool; MAX_MODEL_ALLOCS],
    slot_phys: [u64; MAX_MODEL_ALLOCS],
    slot_len: [usize; MAX_MODEL_ALLOCS],
    fail_after_allocs: Option<usize>,
}

impl Default for SyntheticDma {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticDma {
    pub const fn new() -> Self {
        Self {
            memory: [0; MODEL_DMA_SIZE],
            next: 0,
            allocations: 0,
            frees: 0,
            live_allocations: 0,
            live_bytes: 0,
            live: [false; MAX_MODEL_ALLOCS],
            slot_phys: [0; MAX_MODEL_ALLOCS],
            slot_len: [0; MAX_MODEL_ALLOCS],
            fail_after_allocs: None,
        }
    }

    pub fn set_fail_after_allocs(&mut self, limit: Option<usize>) {
        self.fail_after_allocs = limit;
    }

    pub const fn total_allocations(&self) -> usize {
        self.allocations
    }

    pub const fn total_frees(&self) -> usize {
        self.frees
    }

    pub const fn live_allocations(&self) -> usize {
        self.live_allocations
    }

    pub const fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    pub fn read_phys(&self, phys: u64, len: usize) -> Option<&[u8]> {
        if phys < MODEL_DMA_BASE {
            return None;
        }
        let offset = (phys - MODEL_DMA_BASE) as usize;
        let end = offset.checked_add(len)?;
        if end > MODEL_DMA_SIZE || end > self.next {
            return None;
        }
        Some(&self.memory[offset..end])
    }
}

impl DmaAllocator for SyntheticDma {
    fn alloc(&mut self, len: usize) -> Result<DmaBlock, WlanError> {
        if self
            .fail_after_allocs
            .is_some_and(|limit| self.allocations >= limit)
        {
            return Err(WlanError::DmaAllocationFailed);
        }
        let Some(slot) = self.live.iter().position(|used| !used) else {
            return Err(WlanError::DmaAllocationFailed);
        };
        let aligned_len = len.max(1).next_multiple_of(64);
        let end = self
            .next
            .checked_add(aligned_len)
            .ok_or(WlanError::DmaAllocationFailed)?;
        if end > MODEL_DMA_SIZE {
            return Err(WlanError::DmaAllocationFailed);
        }
        let offset = self.next;
        self.next = end;
        self.memory[offset..offset + len].fill(0);
        let phys = MODEL_DMA_BASE + offset as u64;
        self.live[slot] = true;
        self.slot_phys[slot] = phys;
        self.slot_len[slot] = len;
        self.live_allocations += 1;
        self.live_bytes += len;
        self.allocations += 1;
        Ok(DmaBlock {
            phys,
            len: len as u32,
            cookie: slot as u64,
        })
    }

    fn write(&mut self, block: DmaBlock, offset: usize, data: &[u8]) -> Result<(), WlanError> {
        let slot = block.cookie as usize;
        if slot >= MAX_MODEL_ALLOCS
            || !self.live[slot]
            || self.slot_phys[slot] != block.phys
            || self.slot_len[slot] != block.len as usize
        {
            return Err(WlanError::DmaBounds);
        }
        let end = offset.checked_add(data.len()).ok_or(WlanError::DmaBounds)?;
        if end > block.len as usize {
            return Err(WlanError::DmaBounds);
        }
        let start = (block.phys - MODEL_DMA_BASE) as usize + offset;
        self.memory[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }

    fn free(&mut self, block: DmaBlock) {
        let slot = block.cookie as usize;
        if slot < MAX_MODEL_ALLOCS
            && self.live[slot]
            && self.slot_phys[slot] == block.phys
            && self.slot_len[slot] == block.len as usize
        {
            self.live[slot] = false;
            self.live_allocations = self.live_allocations.saturating_sub(1);
            self.live_bytes = self.live_bytes.saturating_sub(block.len as usize);
            self.frees += 1;
        }
    }
}

/// Check the serialized 1792-byte context-info image produced by the driver.
pub fn context_info_matches(bytes: &[u8], hw_rev: u32, queues: &BootQueues) -> bool {
    if bytes.len() < CONTEXT_INFO_SIZE {
        return false;
    }
    let le16 = |offset: usize| u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
    let le32 = |offset: usize| {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let le64 = |offset: usize| {
        u64::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ])
    };
    if le16(0) != hw_rev as u16
        || le16(4) != (CONTEXT_INFO_SIZE / 4) as u16
        || le32(8) != (0x0100 | ((queues.num_rbds.trailing_zeros() & 0xf) << 4) | (4 << 9))
        || le64(0x18) != queues.rx_free_rbds
        || le64(0x20) != queues.rx_used_rbds
        || le64(0x28) != queues.rx_status
        || le64(0x30) != queues.cmd_queue
        || bytes[0x38] != queues.cmd_queue_size
    {
        return false;
    }
    let in_dma = |address: u64| {
        (MODEL_DMA_BASE..MODEL_DMA_BASE + MODEL_DMA_SIZE as u64).contains(&address)
            && address & 0x3f == 0
    };
    let mut umac = 0usize;
    let mut lmac = 0usize;
    let mut paging = 0usize;
    for index in 0..64 {
        let umac_addr = le64(0x0c0 + index * 8);
        let lmac_addr = le64(0x2c0 + index * 8);
        let virtual_addr = le64(0x4c0 + index * 8);
        if umac_addr != 0 {
            if !in_dma(umac_addr) {
                return false;
            }
            umac += 1;
        }
        if lmac_addr != 0 {
            if !in_dma(lmac_addr) {
                return false;
            }
            lmac += 1;
        }
        if virtual_addr != 0 {
            if !in_dma(virtual_addr) {
                return false;
            }
            paging += 1;
        }
    }
    let _ = paging;
    umac >= 1 && lmac >= 1
}

/// Summary of the synthetic end-to-end model test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtualSelftest {
    pub ax200_probed: bool,
    pub firmware_requested: bool,
    pub context_info_valid: bool,
    pub firmware_booted: bool,
    pub dma_released: bool,
    pub rfkill_blocked: bool,
    pub bad_image_rejected: bool,
    pub hardware_timeout_detected: bool,
    pub firmware_fault_detected: bool,
    pub dma_rollback_clean: bool,
    pub usb_wlan_recognized: bool,
    pub usb_bluetooth_rejected: bool,
    pub ethernet_via_host_wifi_not_wlan: bool,
    pub discovery_ready: bool,
    pub scan_completed: bool,
    pub connect_associated: bool,
    pub protected_connect_rejected: bool,
    pub physical_control_refused: bool,
    pub passed: bool,
}

impl VirtualSelftest {
    pub const fn all_passed(&self) -> bool {
        self.passed
    }
}

fn synthetic_usb_device(vendor: u16, product: u16) -> [u8; 18] {
    let mut device = [0u8; 18];
    device[0] = 18;
    device[1] = 1;
    device[2..4].copy_from_slice(&0x0200u16.to_le_bytes());
    device[7] = 64;
    device[8..10].copy_from_slice(&vendor.to_le_bytes());
    device[10..12].copy_from_slice(&product.to_le_bytes());
    device[17] = 1;
    device
}

fn synthetic_usb_config(class: u8, subclass: u8, protocol: u8) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    let mut p = 0usize;
    for value in [9, 2, 32, 0, 1, 1, 0, 0x80, 50] {
        bytes[p] = value;
        p += 1;
    }
    for value in [9, 4, 0, 0, 2, class, subclass, protocol, 0] {
        bytes[p] = value;
        p += 1;
    }
    for value in [7, 5, 0x81, 2, 0x00, 0x02, 0] {
        bytes[p] = value;
        p += 1;
    }
    for value in [7, 5, 0x02, 2, 0x00, 0x02, 0] {
        bytes[p] = value;
        p += 1;
    }
    bytes
}

/// Synthetic vendor-specific Realtek RTL8188EU USB device + configuration.
pub fn synthetic_usb_rtl8188eu() -> ([u8; 18], [u8; 32]) {
    (
        synthetic_usb_device(0x0bda, 0x8179),
        synthetic_usb_config(0xff, 0xff, 0xff),
    )
}

/// Synthetic Bluetooth controller descriptors (must not be accepted as WLAN).
pub fn synthetic_usb_bluetooth() -> ([u8; 18], [u8; 32]) {
    (
        synthetic_usb_device(0x8087, 0x0029),
        synthetic_usb_config(0xe0, 0x01, 0x01),
    )
}

pub const VIRTUAL_OPEN_SSID: &str = "RustOS-Lab";

/// Three deterministic synthetic BSS entries. None comes from a radio scan.
pub fn synthetic_scan_entries() -> [BssEntry; 3] {
    [
        BssEntry {
            ssid: Ssid::new(VIRTUAL_OPEN_SSID).unwrap_or(Ssid::empty()),
            bssid: [0x02, 0x52, 0x55, 0x53, 0x54, 0x01],
            frequency_mhz: 2412,
            channel: 1,
            band: Band::Ghz2_4,
            signal_dbm: -42,
            security: Security::Open,
            hidden: false,
        },
        BssEntry {
            ssid: Ssid::new("RustOS-Guest").unwrap_or(Ssid::empty()),
            bssid: [0x02, 0x52, 0x55, 0x53, 0x54, 0x02],
            frequency_mhz: 5180,
            channel: 36,
            band: Band::Ghz5,
            signal_dbm: -58,
            security: Security::Wpa2Psk,
            hidden: false,
        },
        BssEntry {
            ssid: Ssid::new("RustOS-WPA3").unwrap_or(Ssid::empty()),
            bssid: [0x02, 0x52, 0x55, 0x53, 0x54, 0x03],
            frequency_mhz: 5745,
            channel: 149,
            band: Band::Ghz5,
            signal_dbm: -71,
            security: Security::Wpa3Sae,
            hidden: false,
        },
    ]
}

/// Deterministic synthetic control-plane backend. It completes scan after one
/// Pending poll and association after Validating -> Associating -> Associated.
/// It only associates to an open entry from synthetic_scan_entries and rejects
/// every other security mode. No password is accepted or stored.
#[derive(Clone, Debug)]
pub struct VirtualWlanBackend {
    scan_polls: u8,
    connect_polls: u8,
    selected_bssid: Option<[u8; 6]>,
    connected: bool,
}

impl Default for VirtualWlanBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualWlanBackend {
    pub const fn new() -> Self {
        Self {
            scan_polls: 0,
            connect_polls: 0,
            selected_bssid: None,
            connected: false,
        }
    }

    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    pub const fn scan_polls(&self) -> u8 {
        self.scan_polls
    }
}

impl ControlBackend for VirtualWlanBackend {
    fn begin_scan(&mut self) -> Result<(), ControlError> {
        self.scan_polls = 0;
        self.selected_bssid = None;
        self.connected = false;
        Ok(())
    }

    fn poll_scan(&mut self, out: &mut ScanTable) -> Result<ScanProgress, ControlError> {
        if self.scan_polls == 0 {
            self.scan_polls = 1;
            return Ok(ScanProgress::Pending);
        }
        for entry in synthetic_scan_entries() {
            out.upsert(entry)?;
        }
        self.scan_polls = 2;
        Ok(ScanProgress::Complete)
    }

    fn begin_connect(&mut self, network: &BssEntry) -> Result<(), ControlError> {
        if !network.is_open() {
            return Err(ControlError::CredentialsNotCollected);
        }
        let exists = synthetic_scan_entries()
            .iter()
            .any(|entry| entry.bssid == network.bssid && entry.ssid == network.ssid);
        if !exists {
            return Err(ControlError::NetworkNotFound);
        }
        self.selected_bssid = Some(network.bssid);
        self.connect_polls = 0;
        self.connected = false;
        Ok(())
    }

    fn poll_connect(&mut self) -> Result<ConnectProgress, ControlError> {
        if self.selected_bssid.is_none() {
            return Err(ControlError::BackendFailed);
        }
        self.connect_polls = self.connect_polls.saturating_add(1);
        if self.connect_polls == 1 {
            Ok(ConnectProgress::Associating)
        } else {
            self.connected = true;
            Ok(ConnectProgress::Associated)
        }
    }

    fn disconnect(&mut self) -> Result<(), ControlError> {
        self.selected_bssid = None;
        self.connect_polls = 0;
        self.connected = false;
        Ok(())
    }
}

/// Build an inventory containing the virtual AX200 in FirmwareBooted state.
pub fn virtual_ax200_inventory() -> WlanInventory {
    let mut inventory = WlanInventory::new();
    let config = synthetic_ax200_pci_config();
    if let Some(index) = inventory.push_pci_at(MODEL_PCI_ADDRESS, &config) {
        if let Some(info) = inventory.get_mut(index) {
            info.virtual_model = true;
            info.driver_state = WlanState::FirmwareBooted;
        }
    }
    inventory
}

/// Run discovery -> scan -> open-network association against the virtual
/// model and return the final snapshot. No physical radio is touched.
pub fn synthetic_control_snapshot() -> WlanLinkSnapshot {
    let inventory = virtual_ax200_inventory();
    let mut backend = VirtualWlanBackend::new();
    let mut controller = WlanController::new();
    controller.begin_discovery();
    controller.finish_discovery(&inventory);
    if controller.begin_scan(&mut backend).is_ok() {
        let _ = controller.poll_scan(&mut backend);
        let _ = controller.poll_scan(&mut backend);
        if controller.connect_network(0, &mut backend).is_ok() {
            let _ = controller.poll_connect(&mut backend);
            let _ = controller.poll_connect(&mut backend);
        }
    }
    controller.snapshot()
}

/// Run every deterministic WLAN virtual-model check. Intended for host tests
/// and the RustOS boot selftest; it touches no real hardware.
pub fn synthetic_selftest() -> VirtualSelftest {
    let mut result = VirtualSelftest {
        ax200_probed: false,
        firmware_requested: false,
        context_info_valid: false,
        firmware_booted: false,
        dma_released: false,
        rfkill_blocked: false,
        bad_image_rejected: false,
        hardware_timeout_detected: false,
        firmware_fault_detected: false,
        dma_rollback_clean: false,
        usb_wlan_recognized: false,
        usb_bluetooth_rejected: false,
        ethernet_via_host_wifi_not_wlan: false,
        discovery_ready: false,
        scan_completed: false,
        connect_associated: false,
        protected_connect_rejected: false,
        physical_control_refused: false,
        passed: false,
    };

    let config = synthetic_ax200_pci_config();
    let Ok(mut driver) = Ax200Driver::probe(&config) else {
        return result;
    };
    result.ax200_probed = true;

    let mut mmio = SyntheticMmio::new();
    let mut dma = SyntheticDma::new();
    let state = driver.initialize(&mut mmio);
    result.firmware_requested = state == WlanState::FirmwareRequired
        && driver.firmware_request() == Some(AX200_FIRMWARE_REQUEST);

    let lmac_data = [0xa5u8; 128];
    let umac_data = [0x5au8; 96];
    let paging_data = [0x3cu8; 64];
    let lmac = [FirmwareSection {
        address: 0x0010_0000,
        data: &lmac_data,
    }];
    let umac = [FirmwareSection {
        address: 0x0020_0000,
        data: &umac_data,
    }];
    let paging = [FirmwareSection {
        address: 0x0030_0000,
        data: &paging_data,
    }];
    let image = FirmwareImage::new(77, &lmac, &umac, &paging);
    if driver
        .load_firmware(&image, MODEL_QUEUES, &mut mmio, &mut dma)
        .is_ok()
    {
        if let Some(context) = mmio
            .context_info_addr()
            .and_then(|address| dma.read_phys(address, CONTEXT_INFO_SIZE))
        {
            result.context_info_valid = context_info_matches(context, mmio.hw_rev(), &MODEL_QUEUES);
        }
        result.firmware_booted = driver.wait_alive(&mut mmio, 8) == WlanState::FirmwareBooted
            && mmio.alive_raises() == 1
            && driver.state() == WlanState::FirmwareBooted;
    }
    let blocks_before = driver.allocated_dma_blocks();
    driver.release_firmware_dma(&mut dma);
    result.dma_released = blocks_before > 0
        && driver.allocated_dma_blocks() == 0
        && dma.live_allocations() == 0
        && dma.live_bytes() == 0
        && dma.total_frees() >= blocks_before;

    // RF-kill path must stop before firmware loading.
    let mut rfkill_mmio = SyntheticMmio::new();
    rfkill_mmio.set_rfkill(true);
    let mut rfkill_dma = SyntheticDma::new();
    if let Ok(mut rfkill_driver) = Ax200Driver::probe(&config) {
        result.rfkill_blocked = rfkill_driver.initialize(&mut rfkill_mmio)
            == WlanState::RadioBlocked
            && rfkill_driver.firmware_request().is_none()
            && rfkill_driver.load_firmware(&image, MODEL_QUEUES, &mut rfkill_mmio, &mut rfkill_dma)
                == Err(WlanError::RadioBlocked)
            && rfkill_mmio.alive_raises() == 0
            && rfkill_dma.live_allocations() == 0;
    }

    // Invalid firmware image is rejected before any DMA block is allocated.
    let empty: [FirmwareSection<'_>; 0] = [];
    let bad_image = FirmwareImage::new(77, &empty, &empty, &[]);
    let mut bad_mmio = SyntheticMmio::new();
    let mut bad_dma = SyntheticDma::new();
    if let Ok(mut bad_driver) = Ax200Driver::probe(&config) {
        let _ = bad_driver.initialize(&mut bad_mmio);
        result.bad_image_rejected =
            bad_driver.load_firmware(&bad_image, MODEL_QUEUES, &mut bad_mmio, &mut bad_dma)
                == Err(WlanError::FirmwareMissingLmacOrUmac)
                && bad_driver.allocated_dma_blocks() == 0
                && bad_dma.live_allocations() == 0;
    }

    // A controller that never acknowledges NIC_READY must time out clearly.
    let mut stuck_mmio = SyntheticMmio::new();
    stuck_mmio.set_hw_ready_fail(true);
    if let Ok(mut stuck_driver) = Ax200Driver::probe(&config) {
        result.hardware_timeout_detected = stuck_driver.initialize(&mut stuck_mmio)
            == WlanState::Error(WlanError::HardwareTimeout);
    }

    // Firmware error interrupt must surface as FirmwareFault.
    let mut fault_mmio = SyntheticMmio::new();
    fault_mmio.set_fail_cpu_init(true);
    let mut fault_dma = SyntheticDma::new();
    if let Ok(mut fault_driver) = Ax200Driver::probe(&config) {
        let _ = fault_driver.initialize(&mut fault_mmio);
        if fault_driver
            .load_firmware(&image, MODEL_QUEUES, &mut fault_mmio, &mut fault_dma)
            .is_ok()
        {
            let _ = fault_driver.wait_alive(&mut fault_mmio, 4);
            result.firmware_fault_detected = fault_driver.state()
                == WlanState::Error(WlanError::FirmwareFault)
                && fault_mmio.boot_fault();
        }
        fault_driver.release_firmware_dma(&mut fault_dma);
    }

    // DMA failure halfway through loading must roll back every allocation.
    let mut fail_mmio = SyntheticMmio::new();
    let mut fail_dma = SyntheticDma::new();
    fail_dma.set_fail_after_allocs(Some(2));
    if let Ok(mut fail_driver) = Ax200Driver::probe(&config) {
        let _ = fail_driver.initialize(&mut fail_mmio);
        result.dma_rollback_clean =
            fail_driver.load_firmware(&image, MODEL_QUEUES, &mut fail_mmio, &mut fail_dma)
                == Err(WlanError::DmaAllocationFailed)
                && fail_driver.allocated_dma_blocks() == 0
                && fail_dma.live_allocations() == 0
                && fail_dma.live_bytes() == 0
                && fail_mmio.context_info_addr().is_none();
    }

    // USB vendor-specific WLAN recognition.
    let (wlan_device, wlan_config) = synthetic_usb_rtl8188eu();
    let mut usb_inventory = WlanInventory::new();
    if lookup_usb(0x0bda, 0x8179).is_some() {
        result.usb_wlan_recognized = usb_inventory
            .push_usb(2, 7, &wlan_device, &wlan_config)
            .is_some()
            && parse_wlan_usb(&wlan_device, &wlan_config).is_some_and(|info| {
                info.chip == Some(WlanChip::RealtekRtl8188eu) && info.has_bulk_pair()
            });
    }
    let (bt_device, bt_config) = synthetic_usb_bluetooth();
    let mut bt_inventory = WlanInventory::new();
    result.usb_bluetooth_rejected = parse_wlan_usb(&bt_device, &bt_config).is_none()
        && bt_inventory
            .push_usb(2, 8, &bt_device, &bt_config)
            .is_none();

    // Guest Ethernet through host Wi-Fi is never classified as WLAN.
    let ethernet = EthernetProperty::new(
        "eth0",
        "e1000 (QEMU user network)",
        true,
        EthernetCarrier::HostWifi,
    );
    let properties = NetworkProperties::from_inventory(&WlanInventory::new(), &[ethernet]);
    result.ethernet_via_host_wifi_not_wlan = properties.ethernet_count() == 1
        && properties.wlan_count() == 0
        && properties.ethernet_via_host_wifi()
        && properties
            .ethernet_adapters()
            .all(|adapter| adapter.detail().contains("not a WLAN adapter"));

    // Discovery -> scan -> open-network association on the virtual backend.
    let virtual_inventory = virtual_ax200_inventory();
    let mut controller = WlanController::new();
    let mut control_backend = VirtualWlanBackend::new();
    controller.begin_discovery();
    let discovered = controller.finish_discovery(&virtual_inventory);
    result.discovery_ready = discovered
        == DiscoveryState::Ready {
            adapters: 1,
            control: ControlAvailability::VirtualModel,
        };
    if controller.begin_scan(&mut control_backend).is_ok()
        && controller.scan_state().is_scanning()
        && matches!(
            controller.poll_scan(&mut control_backend),
            Ok(ScanState::Scanning { .. })
        )
    {
        let scanned = controller.poll_scan(&mut control_backend);
        result.scan_completed = matches!(
            scanned,
            Ok(ScanState::Complete {
                scan_id: 1,
                networks: 3
            })
        ) && controller.results().len() == 3
            && control_backend.scan_polls() == 2;
    }
    if controller.connect_network(0, &mut control_backend).is_ok()
        && matches!(
            controller.connect_state(),
            ConnectState::Validating { network: 0 }
        )
        && matches!(
            controller.poll_connect(&mut control_backend),
            Ok(ConnectState::Associating { network: 0 })
        )
        && matches!(
            controller.poll_connect(&mut control_backend),
            Ok(ConnectState::Connected { network: 0 })
        )
    {
        let snapshot = controller.snapshot();
        result.connect_associated = snapshot.connect.is_connected()
            && snapshot.connected_ssid.is_some_and(|ssid| ssid.as_str() == VIRTUAL_OPEN_SSID)
            && snapshot.is_virtual()
            && snapshot.connect_label() == "associated"
            && control_backend.is_connected();
    }

    // Protected virtual networks must be refused without asking for a password.
    let mut protected = WlanController::new();
    let mut protected_backend = VirtualWlanBackend::new();
    protected.begin_discovery();
    protected.finish_discovery(&virtual_inventory);
    if protected.begin_scan(&mut protected_backend).is_ok() {
        let _ = protected.poll_scan(&mut protected_backend);
        let _ = protected.poll_scan(&mut protected_backend);
    }
    result.protected_connect_rejected = protected.connect_network(1, &mut protected_backend)
        == Err(ControlError::CredentialsNotCollected)
        && matches!(
            protected.connect_state(),
            ConnectState::Failed {
                reason: ControlError::CredentialsNotCollected
            }
        );

    // Physical AX200 bring-up has no command plane: scan/connect must decline.
    let mut physical_inventory = virtual_ax200_inventory();
    if let Some(index) = (0..physical_inventory.len())
        .find(|index| physical_inventory.get(*index).is_some())
    {
        if let Some(info) = physical_inventory.get_mut(index) {
            info.virtual_model = false;
        }
    }
    let mut physical_control = WlanController::new();
    let mut physical_backend = VirtualWlanBackend::new();
    physical_control.begin_discovery();
    let physical_discovery = physical_control.finish_discovery(&physical_inventory);
    result.physical_control_refused = physical_discovery
        == DiscoveryState::Ready {
            adapters: 1,
            control: ControlAvailability::PhysicalBringupOnly,
        }
        && physical_control.begin_scan(&mut physical_backend)
            == Err(ControlError::HardwareUnsupported)
        && matches!(
            physical_control.scan_state(),
            ScanState::Unsupported { .. }
        )
        && physical_control.connect_network(0, &mut physical_backend)
            == Err(ControlError::HardwareUnsupported)
        && matches!(
            physical_control.connect_state(),
            ConnectState::Unsupported { .. }
        );

    result.passed = result.ax200_probed
        && result.firmware_requested
        && result.context_info_valid
        && result.firmware_booted
        && result.dma_released
        && result.rfkill_blocked
        && result.bad_image_rejected
        && result.hardware_timeout_detected
        && result.firmware_fault_detected
        && result.dma_rollback_clean
        && result.usb_wlan_recognized
        && result.usb_bluetooth_rejected
        && result.ethernet_via_host_wifi_not_wlan
        && result.discovery_ready
        && result.scan_completed
        && result.connect_associated
        && result.protected_connect_rejected
        && result.physical_control_refused;
    result
}

impl fmt::Display for VirtualSelftest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ax200_probe={} fw_req={} ctx={} boot={} dma_free={} rfkill={} bad_img={} hw_timeout={} fw_fault={} rollback={} usb_wlan={} bt_reject={} eth_host_wifi_not_wlan={} discovery={} scan={} connect={} protected_reject={} physical_refused={}",
            self.ax200_probed,
            self.firmware_requested,
            self.context_info_valid,
            self.firmware_booted,
            self.dma_released,
            self.rfkill_blocked,
            self.bad_image_rejected,
            self.hardware_timeout_detected,
            self.firmware_fault_detected,
            self.dma_rollback_clean,
            self.usb_wlan_recognized,
            self.usb_bluetooth_rejected,
            self.ethernet_via_host_wifi_not_wlan,
            self.discovery_ready,
            self.scan_completed,
            self.connect_associated,
            self.protected_connect_rejected,
            self.physical_control_refused
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pci::parse_wlan_pci;

    #[test]
    fn synthetic_pci_config_is_a_valid_ax200() {
        let config = synthetic_ax200_pci_config();
        let info = parse_wlan_pci(&config).unwrap();
        assert_eq!(info.chip, Some(WlanChip::IntelAx200));
        assert!(info.capabilities.pcie);
        assert!(info.capabilities.msi);
        assert_eq!(info.bar0.unwrap().base(), Some(MODEL_BAR0));
        assert!(Ax200Driver::probe(&config).is_ok());
    }

    #[test]
    fn full_synthetic_selftest_passes() {
        let summary = synthetic_selftest();
        assert!(summary.passed, "{}", summary);
        assert!(summary.ax200_probed);
        assert!(summary.firmware_requested);
        assert!(summary.context_info_valid);
        assert!(summary.firmware_booted);
        assert!(summary.dma_released);
        assert!(summary.rfkill_blocked);
        assert!(summary.bad_image_rejected);
        assert!(summary.hardware_timeout_detected);
        assert!(summary.firmware_fault_detected);
        assert!(summary.dma_rollback_clean);
        assert!(summary.usb_wlan_recognized);
        assert!(summary.usb_bluetooth_rejected);
        assert!(summary.ethernet_via_host_wifi_not_wlan);
        assert!(summary.discovery_ready);
        assert!(summary.scan_completed);
        assert!(summary.connect_associated);
        assert!(summary.protected_connect_rejected);
        assert!(summary.physical_control_refused);
        assert!(summary.all_passed());
    }

    #[test]
    fn synthetic_control_snapshot_is_honestly_virtual_and_associated() {
        let snapshot = synthetic_control_snapshot();
        assert_eq!(
            snapshot.discovery,
            DiscoveryState::Ready {
                adapters: 1,
                control: ControlAvailability::VirtualModel,
            }
        );
        assert_eq!(
            snapshot.scan,
            ScanState::Complete {
                scan_id: 1,
                networks: 3,
            }
        );
        assert_eq!(snapshot.connect, ConnectState::Connected { network: 0 });
        assert_eq!(
            snapshot.connected_ssid.unwrap().as_str(),
            VIRTUAL_OPEN_SSID
        );
        assert_eq!(snapshot.connected_security, Some(Security::Open));
        assert!(snapshot.is_virtual());
        assert!(snapshot.limitation().contains("no physical radio"));
        assert_eq!(synthetic_scan_entries()[1].security, Security::Wpa2Psk);
    }

    #[test]
    fn dma_allocator_enforces_bounds_and_tracks_frees() {
        let mut dma = SyntheticDma::new();
        let block = dma.alloc(64).unwrap();
        assert!(dma.write(block, 60, &[1, 2, 3, 4, 5]).is_err());
        dma.write(block, 60, &[1, 2, 3, 4]).unwrap();
        assert_eq!(dma.read_phys(block.phys + 60, 4).unwrap(), &[1, 2, 3, 4]);
        assert_eq!(dma.live_allocations(), 1);
        dma.free(block);
        dma.free(block);
        assert_eq!(dma.live_allocations(), 0);
        assert_eq!(dma.total_frees(), 1);
    }
}
