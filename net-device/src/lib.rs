// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS `no_std` polling Ethernet driver for Intel 82540EM-class e1000 NICs.
//!
//! The driver targets QEMU's `e1000` PCI device and compatible Intel
//! controllers (`8086:100E`, `8086:100F`, `8086:1004`).  It owns one MMIO
//! BAR0 mapping and one static, identity-mapped [`Dma`] workspace.  No IRQ,
//! MSI or external crate is used.
//!
//! The stable frame-facing contract is [`FrameDevice`]:
//! [`FrameDevice::receive`] is non-blocking and returns one complete Ethernet
//! frame without FCS; [`FrameDevice::transmit`] accepts one complete Ethernet
//! frame without FCS, pads frames shorter than 60 bytes and waits for TX
//! completion with a bounded timeout.  The link state can be polled at any
//! time; a transition down/up does not require driver reinitialisation.

#![no_std]

mod error;
mod pci;

pub use error::Error;

use core::fmt;
use core::sync::atomic::{fence, Ordering};

use pci::{
    enable_memory_bus_master, is_supported_e1000, read_bar0, PciAddress, PciFunction,
    PCI_COMMAND_BUS_MASTER,
};

/// IP MTU of an ordinary Ethernet frame carried by this driver.
pub const MTU: usize = 1500;
/// Largest Ethernet frame accepted without an FCS (supports a 4-byte VLAN tag).
pub const MAX_FRAME_LEN: usize = 1518;

const MIN_FRAME_LEN: usize = 14;
const MIN_FRAME_ON_WIRE: usize = 60;
const RX_BUFFER_SIZE: usize = 2048;
const TX_BUFFER_SIZE: usize = 2048;
const RX_RING_COUNT: usize = 32;
const TX_RING_COUNT: usize = 16;
const DESC_SIZE: usize = 16;
const RX_DESC_OFFSET: usize = 0;
const TX_DESC_OFFSET: usize = RX_DESC_OFFSET + RX_RING_COUNT * DESC_SIZE;
const RX_BUFFER_OFFSET: usize = 4096;
const TX_BUFFER_OFFSET: usize = RX_BUFFER_OFFSET + RX_RING_COUNT * RX_BUFFER_SIZE;
const DMA_SIZE: usize = TX_BUFFER_OFFSET + TX_RING_COUNT * TX_BUFFER_SIZE;
const MMIO_SIZE: u32 = 128 * 1024;

const RESET_TIMEOUT_SPINS: u64 = 10_000_000;
const TX_TIMEOUT_SPINS: u64 = 100_000_000;

// Intel 82540EM register offsets.
const REG_CTRL: usize = 0x0000;
const REG_STATUS: usize = 0x0008;
const REG_ICR: usize = 0x00C0;
const REG_IMS: usize = 0x00D0;
const REG_IMC: usize = 0x00D8;
const REG_RCTL: usize = 0x0100;
const REG_TCTL: usize = 0x0400;
const REG_TIPG: usize = 0x0410;
const REG_RDBAL: usize = 0x2800;
const REG_RDBAH: usize = 0x2804;
const REG_RDLEN: usize = 0x2808;
const REG_RDH: usize = 0x2810;
const REG_RDT: usize = 0x2818;
const REG_TDBAL: usize = 0x3800;
const REG_TDBAH: usize = 0x3804;
const REG_TDLEN: usize = 0x3808;
const REG_TDH: usize = 0x3810;
const REG_TDT: usize = 0x3818;
const REG_RAL0: usize = 0x5400;
const REG_RAH0: usize = 0x5404;

const CTRL_FD: u32 = 1 << 0;
const CTRL_LRST: u32 = 1 << 3;
const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_FRCSPD: u32 = 1 << 11;
const CTRL_FRCDPX: u32 = 1 << 12;
const CTRL_RST: u32 = 1 << 26;

const STATUS_LU: u32 = 1 << 1;

// RCTL: EN, SBP, UPE, MPE, LPE, BAM, SECRC, BSIZE=2048.
const RCTL_CONFIG: u32 = 0x0400_803E;
// TCTL: EN, PSP, CT=0x0F, COLD=0x40.
const TCTL_CONFIG: u32 = 0x0004_00FA;
const TIPG_CONFIG: u32 = 0x0060_200A;

const RX_STATUS_DD: u8 = 1 << 0;
const RX_STATUS_EOP: u8 = 1 << 1;
const TX_STATUS_DD: u8 = 1 << 0;
const TX_CMD_EOP: u8 = 1 << 0;
const TX_CMD_IFCS: u8 = 1 << 1;
const TX_CMD_RS: u8 = 1 << 3;

/// Ethernet MAC address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct MacAddress(pub [u8; 6]);

impl MacAddress {
    pub const fn octets(self) -> [u8; 6] {
        self.0
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }
}

/// Current physical link state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Down,
    Up,
}

/// Driver counters, useful to both the stack and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DriverStats {
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_dropped: u64,
    pub tx_errors: u64,
}

/// Maps the e1000 128 KiB memory BAR into CPU-accessible MMIO.
pub trait BarMapper {
    /// # Safety
    ///
    /// `phys..phys+length` is a validated memory BAR of the e1000 device and
    /// the returned pointer must stay valid for the lifetime of the driver.
    unsafe fn map_bar(&self, phys: u64, length: u32) -> Result<*mut u8, Error>;
}

/// Stable frame interface consumed by the RustOS network stack.
pub trait FrameDevice {
    fn mac(&self) -> MacAddress;
    /// Read the current physical link state (does not reset the controller).
    fn link(&self) -> LinkState;
    /// Non-blocking receive of one complete Ethernet frame without FCS.
    fn receive(&mut self, frame: &mut [u8]) -> Result<Option<usize>, Error>;
    /// Queue one complete Ethernet frame without FCS and wait (bounded) for
    /// hardware completion.  Frames shorter than 60 bytes are zero-padded.
    fn transmit(&mut self, frame: &[u8]) -> Result<(), Error>;
    fn stats(&self) -> DriverStats;
}

/// Identity-mapped DMA workspace for the e1000 rings and packet buffers.
///
/// Keep one instance in stable identity-mapped memory (normally a `static`)
/// and pass it as `&'static mut` to [`NetDevice::probe`].  The virtual address
/// is used directly as the physical DMA address.
#[repr(C, align(4096))]
pub struct Dma {
    rx_desc: [u8; RX_RING_COUNT * DESC_SIZE],
    tx_desc: [u8; TX_RING_COUNT * DESC_SIZE],
    _pad: [u8; RX_BUFFER_OFFSET - (RX_RING_COUNT + TX_RING_COUNT) * DESC_SIZE],
    rx_buf: [[u8; RX_BUFFER_SIZE]; RX_RING_COUNT],
    tx_buf: [[u8; TX_BUFFER_SIZE]; TX_RING_COUNT],
}

impl Dma {
    pub const fn new() -> Self {
        Self {
            rx_desc: [0; RX_RING_COUNT * DESC_SIZE],
            tx_desc: [0; TX_RING_COUNT * DESC_SIZE],
            _pad: [0; RX_BUFFER_OFFSET - (RX_RING_COUNT + TX_RING_COUNT) * DESC_SIZE],
            rx_buf: [[0; RX_BUFFER_SIZE]; RX_RING_COUNT],
            tx_buf: [[0; TX_BUFFER_SIZE]; TX_RING_COUNT],
        }
    }
}

const _: () = {
    assert!(core::mem::offset_of!(Dma, rx_desc) == RX_DESC_OFFSET);
    assert!(core::mem::offset_of!(Dma, tx_desc) == TX_DESC_OFFSET);
    assert!(core::mem::offset_of!(Dma, rx_buf) == RX_BUFFER_OFFSET);
    assert!(core::mem::offset_of!(Dma, tx_buf) == TX_BUFFER_OFFSET);
    assert!(core::mem::size_of::<Dma>() == DMA_SIZE);
    assert!(DMA_SIZE % 4096 == 0);
    assert!(RX_BUFFER_OFFSET >= (RX_RING_COUNT + TX_RING_COUNT) * DESC_SIZE);
};

#[inline]
fn memory_fence() {
    fence(Ordering::SeqCst);
}

fn valid_mac(bytes: [u8; 6]) -> bool {
    bytes != [0; 6] && bytes != [0xFF; 6] && bytes[0] & 0x01 == 0
}

fn validate_tx_len(len: usize) -> Result<(), Error> {
    if !(MIN_FRAME_LEN..=MAX_FRAME_LEN).contains(&len) {
        return Err(Error::InvalidFrame);
    }
    Ok(())
}

fn wire_len(len: usize) -> usize {
    len.max(MIN_FRAME_ON_WIRE)
}

struct Driver {
    pci: PciAddress,
    mmio: *mut u8,
    original_command: u16,
    pci_touched: bool,
    mmio_accessible: bool,
    active: bool,
    mac: MacAddress,
    base: *mut u8,
    base_phys: u64,
    rx_next: usize,
    tx_next: usize,
    stats: DriverStats,
}

impl Driver {
    fn new(
        pci: PciAddress,
        mmio: *mut u8,
        original_command: u16,
        base: *mut u8,
        base_phys: u64,
    ) -> Self {
        Self {
            pci,
            mmio,
            original_command,
            pci_touched: false,
            mmio_accessible: false,
            active: false,
            mac: MacAddress([0; 6]),
            base,
            base_phys,
            rx_next: 0,
            tx_next: 0,
            stats: DriverStats::default(),
        }
    }

    #[inline]
    unsafe fn read32(&self, reg: usize) -> u32 {
        // SAFETY: reg is a 4-byte-aligned e1000 register within the mapped BAR
        // and the mapping has been validated by probe.
        u32::from_le(unsafe { core::ptr::read_volatile(self.mmio.add(reg) as *const u32) })
    }

    #[inline]
    unsafe fn write32(&self, reg: usize, value: u32) {
        // SAFETY: same register/alignment invariant as read32.
        unsafe {
            core::ptr::write_volatile(self.mmio.add(reg) as *mut u32, value.to_le());
        }
    }

    #[inline]
    unsafe fn dma_write_u16(&self, offset: usize, value: u16) {
        // SAFETY: caller supplies an aligned descriptor/buffer offset.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u16, value.to_le());
        }
    }

    #[inline]
    unsafe fn dma_write_u64(&self, offset: usize, value: u64) {
        // SAFETY: caller supplies an aligned descriptor offset.
        unsafe {
            core::ptr::write_volatile(self.base.add(offset) as *mut u64, value.to_le());
        }
    }

    #[inline]
    unsafe fn dma_read_u16(&self, offset: usize) -> u16 {
        // SAFETY: caller supplies an aligned descriptor offset.
        u16::from_le(unsafe { core::ptr::read_volatile(self.base.add(offset) as *const u16) })
    }

    fn controller_reset(&self) -> Result<(), Error> {
        // Mask and acknowledge everything; polling only.
        // SAFETY: mmio is mapped and callers checked mmio_accessible.
        unsafe {
            self.write32(REG_IMC, 0xFFFF_FFFF);
            self.write32(REG_IMS, 0);
            self.write32(REG_ICR, 0xFFFF_FFFF);
            let ctrl = self.read32(REG_CTRL);
            self.write32(REG_CTRL, ctrl | CTRL_RST);
        }
        memory_fence();
        for _ in 0..RESET_TIMEOUT_SPINS {
            // SAFETY: register remains inside mapped BAR.
            if unsafe { self.read32(REG_CTRL) } & CTRL_RST == 0 {
                memory_fence();
                // A short settling gap for real e1000 silicon; QEMU returns
                // immediately and this is still negligible at probe time.
                for _ in 0..100_000 {
                    core::hint::spin_loop();
                }
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::ResetTimeout)
    }

    fn read_mac(&self) -> MacAddress {
        // SAFETY: RAL0/RAH0 are mapped 32-bit registers.
        let low = unsafe { self.read32(REG_RAL0) };
        let high = unsafe { self.read32(REG_RAH0) };
        MacAddress([
            low as u8,
            (low >> 8) as u8,
            (low >> 16) as u8,
            (low >> 24) as u8,
            high as u8,
            (high >> 8) as u8,
        ])
    }

    fn configure_controller(&self) {
        // SAFETY: mapped registers and controller is out of reset.
        unsafe {
            self.write32(REG_IMC, 0xFFFF_FFFF);
            self.write32(REG_IMS, 0);
            self.write32(REG_ICR, 0xFFFF_FFFF);
            let ctrl = self.read32(REG_CTRL);
            let wanted =
                (ctrl | CTRL_FD | CTRL_ASDE | CTRL_SLU) & !(CTRL_LRST | CTRL_FRCSPD | CTRL_FRCDPX);
            self.write32(REG_CTRL, wanted);
        }
        memory_fence();
    }

    fn bring_up(&mut self) -> Result<(), Error> {
        self.pci_touched = true;
        let function = PciFunction::new(self.pci);
        if let Err(error) = enable_memory_bus_master(&function) {
            return Err(error);
        }
        self.mmio_accessible = true;

        self.controller_reset()?;
        self.configure_controller();

        let mac = self.read_mac();
        if !valid_mac(mac.0) {
            return Err(Error::InvalidMac);
        }
        self.mac = mac;
        self.setup_rings();
        self.active = true;
        Ok(())
    }

    /// Best-effort recovery after a bounded TX timeout: reset the MAC, rebuild
    /// both rings and keep the validated MAC.  If reset also times out the
    /// transport turns inactive, so later calls fail cleanly instead of
    /// reusing an unknown DMA state.
    fn recover_after_timeout(&mut self) {
        self.stats.tx_errors = self.stats.tx_errors.saturating_add(1);
        if self.controller_reset().is_ok() {
            self.configure_controller();
            self.setup_rings();
            self.rx_next = 0;
            self.tx_next = 0;
            self.active = true;
        } else {
            self.active = false;
        }
    }

    fn setup_rings(&self) {
        // SAFETY: DMA is inactive after reset and owns exactly DMA_SIZE bytes.
        unsafe {
            core::ptr::write_bytes(self.base, 0, DMA_SIZE);
        }
        memory_fence();
        for index in 0..RX_RING_COUNT {
            let desc = RX_DESC_OFFSET + index * DESC_SIZE;
            let buffer_phys = self.base_phys + (RX_BUFFER_OFFSET + index * RX_BUFFER_SIZE) as u64;
            // SAFETY: descriptor index is within Dma's ring area.
            unsafe { self.dma_write_u64(desc, buffer_phys) };
        }
        memory_fence();

        let rx_desc_phys = self.base_phys + RX_DESC_OFFSET as u64;
        let tx_desc_phys = self.base_phys + TX_DESC_OFFSET as u64;
        // SAFETY: all registers fit in the validated 128 KiB mapping.
        unsafe {
            self.write32(REG_RDBAL, rx_desc_phys as u32);
            self.write32(REG_RDBAH, (rx_desc_phys >> 32) as u32);
            self.write32(REG_RDLEN, (RX_RING_COUNT * DESC_SIZE) as u32);
            self.write32(REG_RDH, 0);
            self.write32(REG_RDT, (RX_RING_COUNT - 1) as u32);

            self.write32(REG_TDBAL, tx_desc_phys as u32);
            self.write32(REG_TDBAH, (tx_desc_phys >> 32) as u32);
            self.write32(REG_TDLEN, (TX_RING_COUNT * DESC_SIZE) as u32);
            self.write32(REG_TDH, 0);
            self.write32(REG_TDT, 0);
            self.write32(REG_TIPG, TIPG_CONFIG);
            self.write32(REG_TCTL, TCTL_CONFIG);
            self.write32(REG_RCTL, RCTL_CONFIG);
        }
        memory_fence();
    }

    fn link(&self) -> LinkState {
        if !self.active || (!self.mmio_accessible && self.pci_touched) {
            return LinkState::Down;
        }
        // SAFETY: active implies the BAR mapping is valid.
        if unsafe { self.read32(REG_STATUS) } & STATUS_LU != 0 {
            LinkState::Up
        } else {
            LinkState::Down
        }
    }

    fn release_rx_descriptor(&self, index: usize) {
        let status_offset = RX_DESC_OFFSET + index * DESC_SIZE + 12;
        // SAFETY: descriptor offset is within the ring and DMA is owned by the
        // driver; clear DD before returning the slot to hardware.
        unsafe {
            core::ptr::write_volatile(self.base.add(status_offset), 0);
        }
        memory_fence();
        // SAFETY: RDT is a mapped 32-bit register.
        unsafe { self.write32(REG_RDT, index as u32) };
        memory_fence();
    }

    fn receive(&mut self, out: &mut [u8]) -> Result<Option<usize>, Error> {
        if !self.active {
            return Err(Error::DeviceStatus);
        }
        let mut checked = 0usize;
        while checked < RX_RING_COUNT {
            let index = self.rx_next;
            let desc = RX_DESC_OFFSET + index * DESC_SIZE;
            // SAFETY: descriptor fields are aligned little-endian fields within
            // the DMA ring.
            let (status, errors, length) = unsafe {
                let status = core::ptr::read_volatile(self.base.add(desc + 12));
                let errors = core::ptr::read_volatile(self.base.add(desc + 13));
                let length = self.dma_read_u16(desc + 8) as usize;
                (status, errors, length)
            };
            if status & RX_STATUS_DD == 0 {
                return Ok(None);
            }
            memory_fence();

            if status & RX_STATUS_EOP == 0
                || errors != 0
                || length < MIN_FRAME_LEN
                || length > RX_BUFFER_SIZE
            {
                self.stats.rx_dropped = self.stats.rx_dropped.saturating_add(1);
                self.release_rx_descriptor(index);
                self.rx_next = (index + 1) % RX_RING_COUNT;
                checked += 1;
                continue;
            }

            if out.len() < length {
                self.stats.rx_dropped = self.stats.rx_dropped.saturating_add(1);
                self.release_rx_descriptor(index);
                self.rx_next = (index + 1) % RX_RING_COUNT;
                return Err(Error::BufferTooSmall);
            }

            let source_offset = RX_BUFFER_OFFSET + index * RX_BUFFER_SIZE;
            // SAFETY: `source` is the identity-mapped DMA buffer for this
            // descriptor; out cannot overlap the driver's private DMA region.
            unsafe {
                let source = self.base.add(source_offset);
                core::ptr::copy_nonoverlapping(source, out.as_mut_ptr(), length);
            }
            memory_fence();
            self.release_rx_descriptor(index);
            self.rx_next = (index + 1) % RX_RING_COUNT;
            self.stats.rx_frames = self.stats.rx_frames.saturating_add(1);
            return Ok(Some(length));
        }
        Ok(None)
    }

    fn transmit(&mut self, frame: &[u8]) -> Result<(), Error> {
        if !self.active {
            return Err(Error::DeviceStatus);
        }
        validate_tx_len(frame.len())?;
        if self.link() != LinkState::Up {
            return Err(Error::LinkDown);
        }

        let copy_len = wire_len(frame.len());
        let slot = self.tx_next;
        let desc = TX_DESC_OFFSET + slot * DESC_SIZE;
        let buffer_offset = TX_BUFFER_OFFSET + slot * TX_BUFFER_SIZE;
        let buffer_phys = self.base_phys + buffer_offset as u64;
        // SAFETY: slot is within the TX ring; the previous synchronous TX on
        // this slot has completed (or this is its first use).
        unsafe {
            core::ptr::write_bytes(self.base.add(buffer_offset), 0, copy_len);
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                self.base.add(buffer_offset),
                frame.len(),
            );
            self.dma_write_u64(desc, buffer_phys);
            self.dma_write_u16(desc + 8, copy_len as u16);
            core::ptr::write_volatile(self.base.add(desc + 10), 0);
            core::ptr::write_volatile(
                self.base.add(desc + 11),
                TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS,
            );
            core::ptr::write_volatile(self.base.add(desc + 12), 0);
            core::ptr::write_volatile(self.base.add(desc + 13), 0);
            self.dma_write_u16(desc + 14, 0);
        }
        memory_fence();
        let next = (slot + 1) % TX_RING_COUNT;
        // SAFETY: TDT is a mapped 32-bit register.
        unsafe { self.write32(REG_TDT, next as u32) };
        memory_fence();

        for _ in 0..TX_TIMEOUT_SPINS {
            // SAFETY: descriptor status byte is within Dma.
            let status = unsafe { core::ptr::read_volatile(self.base.add(desc + 12)) };
            if status & TX_STATUS_DD != 0 {
                memory_fence();
                self.tx_next = next;
                self.stats.tx_frames = self.stats.tx_frames.saturating_add(1);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        // Keep the timed-out frame as an error, but restore the TX/RX rings so
        // a transient controller stall (or a link drop during a transfer)
        // does not permanently poison every later send.
        self.recover_after_timeout();
        Err(Error::TxTimeout)
    }

    fn shutdown_best_effort(&mut self) {
        if !self.pci_touched {
            self.active = false;
            return;
        }
        let reset_ok = if self.mmio_accessible {
            // SAFETY: mapped registers; stop RX/TX before resetting.
            unsafe {
                self.write32(REG_RCTL, 0);
                self.write32(REG_TCTL, 0);
            }
            memory_fence();
            self.controller_reset().is_ok()
        } else {
            false
        };
        let command = if reset_ok || !self.mmio_accessible {
            self.original_command
        } else {
            self.original_command & !PCI_COMMAND_BUS_MASTER
        };
        PciFunction::new(self.pci).restore_command(command);
        self.pci_touched = false;
        self.mmio_accessible = false;
        self.active = false;
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.shutdown_best_effort();
    }
}

/// Active e1000 network device.
pub struct NetDevice {
    driver: Driver,
}

impl NetDevice {
    /// Scan PCI for a supported e1000 function and bring it up in polling mode.
    ///
    /// `dma` must be a stable identity-mapped [`Dma`] that remains exclusively
    /// owned by the returned device.  A wrong/absent NIC returns `Ok(None)`;
    /// after a failed candidate the original PCI command is restored.
    pub fn probe<M: BarMapper>(mapper: &M, dma: &'static mut Dma) -> Result<Option<Self>, Error> {
        let base = dma as *mut Dma as *mut u8;
        let address = base as usize;
        if address == 0 || address & 0xFFF != 0 {
            return Err(Error::InvalidDma);
        }
        let base_phys = address as u64;
        if base_phys.checked_add(DMA_SIZE as u64).is_none()
            || base_phys
                .checked_add(core::mem::size_of::<Dma>() as u64)
                .is_none()
        {
            return Err(Error::InvalidDma);
        }

        let mut first_error: Option<Error> = None;
        for bus in 0u16..=255 {
            for device in 0u8..32 {
                let function0 = PciFunction::new(PciAddress::new(bus as u8, device, 0));
                if function0.vendor_id() == 0xFFFF {
                    continue;
                }
                let functions = if function0.header_type() & 0x80 != 0 {
                    8
                } else {
                    1
                };
                for function_index in 0..functions {
                    let address = PciAddress::new(bus as u8, device, function_index);
                    let function = PciFunction::new(address);
                    if !is_supported_e1000(function.vendor_id(), function.device_id()) {
                        continue;
                    }
                    let bar = match read_bar0(&function) {
                        Ok(bar) => bar,
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                            continue;
                        }
                    };
                    if bar.checked_add(MMIO_SIZE as u64).is_none() {
                        if first_error.is_none() {
                            first_error = Some(Error::MissingBar);
                        }
                        continue;
                    }
                    // SAFETY: caller upholds the mapper contract for BARs of
                    // supported NICs discovered here.
                    let mmio = match unsafe { mapper.map_bar(bar, MMIO_SIZE) } {
                        Ok(mmio) if !mmio.is_null() && (mmio as usize) & 3 == 0 => mmio,
                        _ => {
                            if first_error.is_none() {
                                first_error = Some(Error::MmioMapping);
                            }
                            continue;
                        }
                    };
                    let original_command = function.command();
                    let mut driver = Driver::new(address, mmio, original_command, base, base_phys);
                    match driver.bring_up() {
                        Ok(()) => return Ok(Some(Self { driver })),
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                            // Dropping `driver` resets the controller and
                            // restores the saved PCI command.
                        }
                    }
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
}

impl FrameDevice for NetDevice {
    fn mac(&self) -> MacAddress {
        self.driver.mac
    }

    fn link(&self) -> LinkState {
        self.driver.link()
    }

    fn receive(&mut self, frame: &mut [u8]) -> Result<Option<usize>, Error> {
        self.driver.receive(frame)
    }

    fn transmit(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.driver.transmit(frame)
    }

    fn stats(&self) -> DriverStats {
        self.driver.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dma_layout_and_const_constructor() {
        static DMA: Dma = Dma::new();
        assert_eq!(core::mem::align_of::<Dma>(), 4096);
        assert_eq!((core::ptr::addr_of!(DMA) as usize) & 0xFFF, 0);
        assert_eq!(core::mem::size_of::<Dma>(), DMA_SIZE);
        assert_eq!(DMA_SIZE, 100 * 1024);
    }

    #[test]
    fn frame_length_limits_and_padding() {
        assert!(validate_tx_len(14).is_ok());
        assert!(validate_tx_len(60).is_ok());
        assert!(validate_tx_len(1514).is_ok());
        assert!(validate_tx_len(MAX_FRAME_LEN).is_ok());
        assert_eq!(validate_tx_len(13), Err(Error::InvalidFrame));
        assert_eq!(validate_tx_len(MAX_FRAME_LEN + 1), Err(Error::InvalidFrame));
        assert_eq!(wire_len(14), 60);
        assert_eq!(wire_len(42), 60);
        assert_eq!(wire_len(60), 60);
        assert_eq!(wire_len(1514), 1514);
    }

    #[test]
    fn mac_validation_and_formatting() {
        assert!(valid_mac([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]));
        assert!(!valid_mac([0; 6]));
        assert!(!valid_mac([0xFF; 6]));
        assert!(!valid_mac([0x01, 0x00, 0x5E, 0x00, 0x00, 0x01]));
        let mac = MacAddress([0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF]);
        assert_eq!(mac.octets(), [0x52, 0x54, 0x00, 0xAB, 0xCD, 0xEF]);
    }
}
