// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Intel HDA audio adapter for kernel-v3.
//!
//! Probes the PCI multimedia-audio controller, identity-maps BAR0, supplies
//! static identity-addressed DMA rings and drives the no_std `rustos-audio`
//! controller. Output is stereo 48 kHz signed 16-bit PCM through a real HDA
//! stream descriptor and BDL; no input/microphone stream is ever armed.
//!
//! All public operations are non-panicking. A machine without HDA (or without
//! an output codec) boots normally, logs the exact absence, and reports
//! `available = false` to the driver registry and system properties.

#![allow(dead_code)]

use core::fmt;
use core::ptr;

use rustos_audio::hda::{
    BDL_ENTRIES, CORB_ENTRIES, CapturePoint, DmaLayout, HDA_MMIO_SIZE, HdaController, HdaError,
    HdaIo, OutputPath, PCM_MAX_SAMPLES, PlaybackStatus, RIRB_ENTRIES,
};
use rustos_audio::{AudioState, BdlEntry};
use rustos_cpu::asm::InterruptGuard;
use rustos_cpu::sync::SyncUnsafeCell;
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PageFlags};
use rustos_storage::pci::{PciAddress, PciConfig, enable_memory_and_bus_master};

use crate::drivers::{self, Owner};

const MAX_OUTPUTS: usize = 8;
const MAX_CAPTURE_POINTS: usize = 4;
const AUDIO_CLASS: u8 = 0x04;
const AUDIO_SUBCLASS_HDA: u8 = 0x03;
const PCI_COMMAND_MEMORY_AND_BUS_MASTER: u16 = 0x0006;

#[repr(C, align(4096))]
struct DmaCorb([u32; CORB_ENTRIES]);
#[repr(C, align(4096))]
struct DmaRirb([u64; RIRB_ENTRIES]);
#[repr(C, align(4096))]
struct DmaBdl([BdlEntry; BDL_ENTRIES]);
#[repr(C, align(4096))]
struct DmaPcm([i16; PCM_MAX_SAMPLES]);
#[repr(C, align(4096))]
struct DmaSource([i16; PCM_MAX_SAMPLES]);

static CORB_DMA: SyncUnsafeCell<DmaCorb> = SyncUnsafeCell::new(DmaCorb([0; CORB_ENTRIES]));
static RIRB_DMA: SyncUnsafeCell<DmaRirb> = SyncUnsafeCell::new(DmaRirb([0; RIRB_ENTRIES]));
static BDL_DMA: SyncUnsafeCell<DmaBdl> = SyncUnsafeCell::new(DmaBdl(
    [BdlEntry {
        address: 0,
        length: 0,
        flags: 0,
    }; BDL_ENTRIES],
));
static PCM_DMA: SyncUnsafeCell<DmaPcm> = SyncUnsafeCell::new(DmaPcm([0; PCM_MAX_SAMPLES]));
static SOURCE_DMA: SyncUnsafeCell<DmaSource> = SyncUnsafeCell::new(DmaSource([0; PCM_MAX_SAMPLES]));

/// Output description copied out of the live controller for system settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputSummary {
    pub label: &'static str,
    pub pin_nid: u8,
    pub dac_nid: u8,
    pub device: u8,
}

impl OutputSummary {
    const EMPTY: Self = Self {
        label: "",
        pin_nid: 0,
        dac_nid: 0,
        device: 0,
    };
}

/// Consistent snapshot for shell-ui System Settings / System Properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioStatus {
    /// Probe was attempted (always true after `use crate::audio::init`).
    pub initialized: bool,
    /// HDA controller, codec and at least one output path are operational.
    pub available: bool,
    pub controller: &'static str,
    pub pci_bus: u8,
    pub pci_device: u8,
    pub pci_function: u8,
    pub pci_vendor: u16,
    pub pci_device_id: u16,
    pub bar: u64,
    pub codec_vendor_id: u32,
    pub codec_nodes: usize,
    pub outputs: [OutputSummary; MAX_OUTPUTS],
    pub output_count: usize,
    pub selected_output: usize,
    pub volume: u8,
    pub muted: bool,
    pub playback: PlaybackStatus,
    pub capture_points: [CapturePoint; MAX_CAPTURE_POINTS],
    pub capture_count: usize,
    /// Always false: playback-only adapter never starts input capture.
    pub capture_enabled: bool,
    pub last_error: Option<&'static str>,
    pub startup_notice_enabled: bool,
}

impl AudioStatus {
    const fn empty() -> Self {
        Self {
            initialized: false,
            available: false,
            controller: "none",
            pci_bus: 0,
            pci_device: 0,
            pci_function: 0,
            pci_vendor: 0,
            pci_device_id: 0,
            bar: 0,
            codec_vendor_id: 0,
            codec_nodes: 0,
            outputs: [OutputSummary::EMPTY; MAX_OUTPUTS],
            output_count: 0,
            selected_output: 0,
            volume: AudioState::new().volume(),
            muted: false,
            playback: PlaybackStatus::Idle,
            capture_points: [CapturePoint {
                codec_addr: 0,
                adc_nid: 0,
                enabled: false,
            }; MAX_CAPTURE_POINTS],
            capture_count: 0,
            capture_enabled: false,
            last_error: None,
            startup_notice_enabled: true,
        }
    }
}

impl Default for AudioStatus {
    fn default() -> Self {
        Self::empty()
    }
}

/// Read-only capture attachment publication for the capture subsystem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureStatus {
    pub points: [CapturePoint; MAX_CAPTURE_POINTS],
    pub count: usize,
    pub enabled: bool,
}

impl CaptureStatus {
    const fn empty() -> Self {
        Self {
            points: [CapturePoint {
                codec_addr: 0,
                adc_nid: 0,
                enabled: false,
            }; MAX_CAPTURE_POINTS],
            count: 0,
            enabled: false,
        }
    }
}

struct KernelHdaIo {
    mmio_base: u64,
}

impl KernelHdaIo {
    unsafe fn read8_raw(&self, offset: u16) -> u8 {
        // SAFETY: the adapter identity-mapped the 16 KiB BAR window and this
        // offset is within it (HDA registers are little-endian MMIO).
        unsafe { ptr::read_volatile((self.mmio_base + offset as u64) as *const u8) }
    }

    unsafe fn read16_raw(&self, offset: u16) -> u16 {
        // SAFETY: as `read8_raw`; HDA 16-bit registers are dword-aligned
        // within the mapped BAR.
        unsafe { ptr::read_volatile((self.mmio_base + offset as u64) as *const u16) }
    }

    unsafe fn read32_raw(&self, offset: u16) -> u32 {
        // SAFETY: as `read8_raw`; register offsets are dword-aligned.
        unsafe { ptr::read_volatile((self.mmio_base + offset as u64) as *const u32) }
    }
}

impl HdaIo for KernelHdaIo {
    fn read8(&mut self, offset: u16) -> u8 {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe { self.read8_raw(offset) }
    }

    fn write8(&mut self, offset: u16, value: u8) {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe {
            ptr::write_volatile((self.mmio_base + offset as u64) as *mut u8, value);
        }
    }

    fn read16(&mut self, offset: u16) -> u16 {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe { self.read16_raw(offset) }
    }

    fn write16(&mut self, offset: u16, value: u16) {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe {
            ptr::write_volatile((self.mmio_base + offset as u64) as *mut u16, value);
        }
    }

    fn read32(&mut self, offset: u16) -> u32 {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe { self.read32_raw(offset) }
    }

    fn write32(&mut self, offset: u16, value: u32) {
        // SAFETY: callers only pass validated HDA register offsets.
        unsafe {
            ptr::write_volatile((self.mmio_base + offset as u64) as *mut u32, value);
        }
    }

    fn dma_read32(&mut self, address: u64) -> u32 {
        // SAFETY: every DMA address comes from the five 4 KiB-aligned static
        // buffers below in the identity-mapped kernel image.
        unsafe { ptr::read_volatile(address as *const u32) }
    }

    fn dma_write32(&mut self, address: u64, value: u32) {
        // SAFETY: see `dma_read32`.
        unsafe { ptr::write_volatile(address as *mut u32, value) }
    }

    fn delay_us(&mut self, microseconds: u32) {
        if microseconds == 0 {
            return;
        }
        // Conservative 3 GHz-equivalent TSC pacing. It may wait longer on a
        // slower machine, never shorter on a faster one, and only runs during
        // controller/codec handshakes that should complete immediately.
        let cycles = microseconds as u64 * 3_000;
        // SAFETY: RDTSC is available in ring 0 on x86_64.
        let start = unsafe { core::arch::x86_64::_rdtsc() };
        loop {
            // SAFETY: same as above.
            let now = unsafe { core::arch::x86_64::_rdtsc() };
            if now.wrapping_sub(start) >= cycles {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

struct PciHda {
    address: PciAddress,
    vendor: u16,
    device: u16,
    command: u16,
    bar: u64,
}

struct AudioService {
    status: AudioStatus,
    controller: Option<HdaController<KernelHdaIo>>,
    startup_pending: bool,
}

impl AudioService {
    const fn new() -> Self {
        Self {
            status: AudioStatus::empty(),
            controller: None,
            startup_pending: false,
        }
    }
}

static SERVICE: SyncUnsafeCell<AudioService> = SyncUnsafeCell::new(AudioService::new());

fn with_service<R>(f: impl FnOnce(&mut AudioService) -> R) -> R {
    let _guard = InterruptGuard::new();
    // SAFETY: single-core kernel; every access is serialized by disabling
    // interrupts, and callbacks never re-enter this module.
    let service = unsafe { &mut *SERVICE.get() };
    f(service)
}

fn error_name(error: HdaError) -> &'static str {
    match error {
        HdaError::InvalidDmaLayout => "invalid-dma-layout",
        HdaError::ControllerResetTimeout => "controller-reset-timeout",
        HdaError::RingResetTimeout => "ring-reset-timeout",
        HdaError::CommandTimeout => "codec-command-timeout",
        HdaError::NoCodec => "no-codec",
        HdaError::NoOutput => "no-output-path",
        HdaError::InvalidOutput => "invalid-output",
        HdaError::InvalidStream => "invalid-stream",
        HdaError::UnsupportedCodecFormat => "unsupported-codec",
        HdaError::NoPcmData => "no-pcm-data",
        HdaError::Wav(_) => "unsupported-wav",
    }
}

fn dma_layout() -> DmaLayout {
    DmaLayout {
        corb_base: CORB_DMA.get() as u64,
        rirb_base: RIRB_DMA.get() as u64,
        bdl_base: BDL_DMA.get() as u64,
        pcm_base: PCM_DMA.get() as u64,
        source_base: SOURCE_DMA.get() as u64,
    }
}

fn find_hda() -> Option<PciHda> {
    for bus in 0u16..=255 {
        for device in 0u8..32 {
            let base = PciAddress::new(bus as u8, device, 0);
            if !PciConfig::present(base) {
                continue;
            }
            let header = PciConfig::read8(base, 0x0e);
            let functions = if header & 0x80 != 0 { 8 } else { 1 };
            for function in 0..functions {
                let address = PciAddress::new(bus as u8, device, function);
                if !PciConfig::present(address) {
                    continue;
                }
                let (class, subclass, _) = PciConfig::class_code(address);
                if class != AUDIO_CLASS || subclass != AUDIO_SUBCLASS_HDA {
                    continue;
                }
                let command = enable_memory_and_bus_master(address);
                let raw = PciConfig::read32(address, 0x10);
                if raw & 1 != 0 || raw & !0x0f == 0 {
                    continue;
                }
                let mut bar = (raw & !0x0f) as u64;
                if (raw >> 1) & 0x03 == 0x02 {
                    bar |= (PciConfig::read32(address, 0x14) as u64) << 32;
                }
                return Some(PciHda {
                    address,
                    vendor: PciConfig::vendor_id(address),
                    device: PciConfig::device_id(address),
                    command,
                    bar,
                });
            }
        }
    }
    None
}

#[derive(Clone, Copy)]
struct BootConfig {
    volume: Option<u8>,
    muted: Option<bool>,
    output: Option<usize>,
    startup_notice: bool,
}

impl BootConfig {
    const fn new() -> Self {
        Self {
            volume: None,
            muted: None,
            output: None,
            startup_notice: true,
        }
    }
}

fn fw_cfg_select(selector: u16) {
    // SAFETY: QEMU fw_cfg control port is 0x510 in ring 0; if the file is
    // absent the read below fails validation without side effects.
    unsafe { rustos_cpu::asm::outw(0x510, selector) }
}

fn fw_cfg_read_byte() -> u8 {
    // SAFETY: paired with `fw_cfg_select`; data port is 0x511.
    unsafe { rustos_cpu::asm::inb(0x511) }
}

fn fw_cfg_read_bytes(out: &mut [u8]) {
    for byte in out {
        *byte = fw_cfg_read_byte();
    }
}

fn be_u16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn fw_cfg_find(name: &[u8]) -> Option<(u16, usize)> {
    fw_cfg_select(0x0000);
    let mut magic = [0u8; 4];
    fw_cfg_read_bytes(&mut magic);
    if &magic != b"QEMU" {
        return None;
    }
    // FW_CFG_FILE_DIR selector (QEMU fw_cfg ABI: 0x0000 signature,
    // 0x0019 file directory).
    fw_cfg_select(0x0019);
    let mut count_bytes = [0u8; 4];
    fw_cfg_read_bytes(&mut count_bytes);
    let count = be_u32(&count_bytes).min(128);
    for _ in 0..count {
        let mut entry = [0u8; 64];
        fw_cfg_read_bytes(&mut entry);
        let size = be_u32(&entry[0..4]) as usize;
        let selector = be_u16(&entry[4..6]);
        let raw_name = &entry[8..64];
        let name_len = raw_name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(raw_name.len());
        if &raw_name[..name_len] == name {
            return Some((selector, size));
        }
    }
    None
}

fn read_boot_config() -> BootConfig {
    let mut config = BootConfig::new();
    let Some((selector, size)) = fw_cfg_find(b"opt/rustos/audio") else {
        return config;
    };
    let mut bytes = [0u8; 96];
    let len = size.min(bytes.len());
    fw_cfg_select(selector);
    fw_cfg_read_bytes(&mut bytes[..len]);
    let text = &bytes[..len];

    let mut start = 0usize;
    while start < text.len() {
        let mut end = start;
        while end < text.len() && text[end] != b';' {
            end += 1;
        }
        let entry = &text[start..end];
        if let Some(eq) = entry.iter().position(|&byte| byte == b'=') {
            let key = trim_ascii(&entry[..eq]);
            let value = trim_ascii(&entry[eq + 1..]);
            if key == b"volume" {
                if let Some(parsed) = parse_ascii_u8(value) {
                    config.volume = Some(parsed.min(100));
                }
            } else if key == b"mute" {
                if let Some(parsed) = parse_ascii_bool(value) {
                    config.muted = Some(parsed);
                }
            } else if key == b"output" {
                if let Some(parsed) = parse_ascii_u8(value) {
                    config.output = Some(parsed as usize);
                }
            } else if key == b"notify" {
                if let Some(parsed) = parse_ascii_bool(value) {
                    config.startup_notice = parsed;
                }
            }
        }
        start = end.saturating_add(1);
    }
    config
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn parse_ascii_u8(bytes: &[u8]) -> Option<u8> {
    if bytes.is_empty() || bytes.len() > 3 {
        return None;
    }
    let mut value = 0u16;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + (byte - b'0') as u16;
    }
    if value > 255 { None } else { Some(value as u8) }
}

fn parse_ascii_bool(bytes: &[u8]) -> Option<bool> {
    if bytes == b"1" || bytes.eq_ignore_ascii_case(b"true") || bytes.eq_ignore_ascii_case(b"on") {
        Some(true)
    } else if bytes == b"0"
        || bytes.eq_ignore_ascii_case(b"false")
        || bytes.eq_ignore_ascii_case(b"off")
    {
        Some(false)
    } else {
        None
    }
}

fn summary(path: &OutputPath) -> OutputSummary {
    OutputSummary {
        label: path.label(),
        pin_nid: path.pin_nid,
        dac_nid: path.dac_nid,
        device: path.device,
    }
}

/// Probe and initialize Intel HDA playback. Never panics; absence is non-fatal.
pub fn init(space: &mut AddressSpace<&mut FrameAllocator<'static>>) {
    let config = read_boot_config();
    with_service(|service| {
        service.status.initialized = true;
        service.status.startup_notice_enabled = config.startup_notice;
        service.startup_pending = false;
    });
    kprintln!("[audio] probing Intel HDA (output-only; capture never armed)");

    let Some(pci) = find_hda() else {
        with_service(|service| {
            service.status.controller = "none";
            service.status.last_error = Some("no-hda-controller");
        });
        kprintln!("[audio] NO-CARD: no Intel HDA controller (class 04:03); audio unavailable");
        drivers::set_owner_ready(Owner::Audio, false);
        return;
    };

    kprintln!(
        "[audio] HDA PCI {:02x}:{:02x}.{} vendor={:04x} device={:04x} command={:#06x} BAR0={:#x}",
        pci.address.bus,
        pci.address.device,
        pci.address.function,
        pci.vendor,
        pci.device,
        pci.command,
        pci.bar
    );
    if pci.command & PCI_COMMAND_MEMORY_AND_BUS_MASTER != PCI_COMMAND_MEMORY_AND_BUS_MASTER {
        kprintln!(
            "[audio] PCI memory/bus-master enable incomplete (command {:#06x})",
            pci.command
        );
    }

    let mmio_base = pci.bar & !(HDA_MMIO_SIZE - 1);
    let mmio_flags = PageFlags::WRITABLE | PageFlags::NO_EXECUTE | PageFlags::CACHE_DISABLE;
    let mmio_changed = match space.remap_identity_range(mmio_base, HDA_MMIO_SIZE, mmio_flags) {
        Ok(changed) => changed,
        Err(error) => {
            with_service(|service| {
                service.status.pci_bus = pci.address.bus;
                service.status.pci_device = pci.address.device;
                service.status.pci_function = pci.address.function;
                service.status.pci_vendor = pci.vendor;
                service.status.pci_device_id = pci.device;
                service.status.bar = pci.bar;
                service.status.last_error = Some("mmio-map-failed");
            });
            kprintln!(
                "[audio] cannot identity-map HDA BAR {:#x}..{:#x}: {}",
                mmio_base,
                mmio_base + HDA_MMIO_SIZE,
                error
            );
            drivers::set_owner_ready(Owner::Audio, false);
            return;
        }
    };
    if mmio_changed {
        // SAFETY: the boot identity map covers this code and stack; HDA is
        // probed before any AP worker accesses the device, and a CR3 reload
        // invalidates any stale WB/huge translation for the BAR range.
        unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
    }

    let mut controller = match HdaController::new(KernelHdaIo { mmio_base: pci.bar }, dma_layout())
    {
        Ok(controller) => controller,
        Err(error) => {
            with_service(|service| {
                service.status.pci_bus = pci.address.bus;
                service.status.pci_device = pci.address.device;
                service.status.pci_function = pci.address.function;
                service.status.pci_vendor = pci.vendor;
                service.status.pci_device_id = pci.device;
                service.status.bar = pci.bar;
                service.status.last_error = Some(error_name(error));
            });
            kprintln!("[audio] HDA driver construction failed: {:?}", error);
            drivers::set_owner_ready(Owner::Audio, false);
            return;
        }
    };

    let info = match controller.init() {
        Ok(info) => info,
        Err(error) => {
            with_service(|service| {
                service.status.pci_bus = pci.address.bus;
                service.status.pci_device = pci.address.device;
                service.status.pci_function = pci.address.function;
                service.status.pci_vendor = pci.vendor;
                service.status.pci_device_id = pci.device;
                service.status.bar = pci.bar;
                service.status.last_error = Some(error_name(error));
            });
            kprintln!(
                "[audio] HDA init failed: {:?} (BAR {:#x}); audio unavailable",
                error,
                pci.bar
            );
            drivers::set_owner_ready(Owner::Audio, false);
            return;
        }
    };

    if let Some(volume) = config.volume {
        controller.set_volume(volume);
    }
    if let Some(muted) = config.muted {
        controller.set_muted(muted);
    }
    if let Some(output) = config.output {
        if controller.select_output(output).is_err() {
            kprintln!(
                "[audio] configured output {} does not exist (found {})",
                output,
                info.outputs
            );
        }
    }

    let state = controller.state();
    let mut outputs = [OutputSummary::EMPTY; MAX_OUTPUTS];
    for (index, path) in controller.outputs().iter().enumerate().take(MAX_OUTPUTS) {
        outputs[index] = summary(path);
    }
    let mut capture_points = [CapturePoint {
        codec_addr: 0,
        adc_nid: 0,
        enabled: false,
    }; MAX_CAPTURE_POINTS];
    for (index, point) in controller
        .capture_points()
        .iter()
        .enumerate()
        .take(MAX_CAPTURE_POINTS)
    {
        capture_points[index] = *point;
    }
    let capture_count = controller.capture_points().len().min(MAX_CAPTURE_POINTS);
    let output_count = controller.outputs().len().min(MAX_OUTPUTS);

    let selected = controller.state().output();
    with_service(|service| {
        service.controller = Some(controller);
        service.status.available = true;
        service.status.controller = "Intel HDA";
        service.status.pci_bus = pci.address.bus;
        service.status.pci_device = pci.address.device;
        service.status.pci_function = pci.address.function;
        service.status.pci_vendor = pci.vendor;
        service.status.pci_device_id = pci.device;
        service.status.bar = pci.bar;
        service.status.codec_vendor_id = info.vendor_id;
        service.status.codec_nodes = info.nodes;
        service.status.outputs = outputs;
        service.status.output_count = output_count;
        service.status.selected_output = selected;
        service.status.volume = state.volume();
        service.status.muted = state.muted();
        service.status.playback = PlaybackStatus::Idle;
        service.status.capture_points = capture_points;
        service.status.capture_count = capture_count;
        service.status.capture_enabled = false;
        service.status.last_error = None;
    });

    kprintln!(
        "[audio] READY: Intel HDA codec={} vendor={:#010x} nodes={} streams in/out={}/{} GCAP={:#06x}",
        info.codec_addr,
        info.vendor_id,
        info.nodes,
        info.input_streams,
        info.output_streams,
        info.gcap
    );
    for (index, output) in outputs[..output_count].iter().enumerate() {
        kprintln!(
            "[audio] output {}: {} (pin={} dac={} device={}){}",
            index,
            output.label,
            output.pin_nid,
            output.dac_nid,
            output.device,
            if index == selected { " *selected" } else { "" }
        );
    }
    kprintln!(
        "[audio] volume={}% muted={} startup_notice={} capture=disabled ({} read-only ADC attachment(s))",
        state.volume(),
        state.muted(),
        config.startup_notice,
        capture_count
    );
    kprintln!("[audio] capture: no input stream armed, no input pin enabled");
    drivers::set_owner_ready(Owner::Audio, true);
}

/// Start the two-tone system notification if an output codec is available.
pub fn play_notification() -> bool {
    let result = with_service(|service| {
        let Some(controller) = service.controller.as_mut() else {
            return None;
        };
        match controller.play_notification() {
            Ok(samples) => {
                service.status.playback = PlaybackStatus::Playing {
                    position_bytes: 0,
                    total_bytes: (samples * 2) as u32,
                };
                Some(Ok(samples))
            }
            Err(error) => Some(Err(error)),
        }
    });
    match result {
        Some(Ok(samples)) => {
            kprintln!(
                "[audio] notification start: {} stereo samples (48 kHz S16, inline notification chime)",
                samples
            );
            true
        }
        Some(Err(error)) => {
            kprintln!("[audio] notification failed: {:?}", error);
            false
        }
        None => {
            kprintln!("[audio] notification skipped: audio unavailable");
            false
        }
    }
}

/// Arm the startup notification unless `notify=0` was set in the optional
/// `opt/rustos/audio` fw_cfg configuration.
///
/// Playback begins in the first cooperative [`poll`] call, after the
/// GUI/shell has reached its event loop. This avoids letting a notification
/// loop during a slow splash/initialisation before anyone can service BDL
/// completion.
pub fn startup_notification() -> bool {
    with_service(|service| {
        if !service.status.available || !service.status.startup_notice_enabled {
            return false;
        }
        service.startup_pending = true;
        true
    })
}

/// Progress the active DMA stream; call from the cooperative kernel/GUI loop.
pub fn poll() {
    let start_pending = with_service(|service| {
        if service.startup_pending {
            service.startup_pending = false;
            true
        } else {
            false
        }
    });
    if start_pending {
        let _ = play_notification();
    }
    let status = with_service(|service| {
        let Some(controller) = service.controller.as_mut() else {
            return PlaybackStatus::Idle;
        };
        let status = controller.poll();
        service.status.playback = status;
        service.status.volume = controller.state().volume();
        service.status.muted = controller.state().muted();
        service.status.selected_output = controller.state().output();
        status
    });
    if status == PlaybackStatus::Completed {
        kprintln!("[audio] playback complete");
    }
}

/// Apply a system volume percentage (`0..=100`, clamped).
pub fn set_volume(percent: u8) -> u8 {
    let (volume, previous, muted) = with_service(|service| {
        let previous = service.status.volume;
        let clamped = percent.min(100);
        service.status.volume = clamped;
        if let Some(controller) = service.controller.as_mut() {
            service.status.volume = controller.set_volume(clamped);
        }
        (service.status.volume, previous, service.status.muted)
    });
    if volume != previous {
        kprintln!("[audio] volume={}% muted={}", volume, muted);
    }
    volume
}

/// Apply system mute. Muting stops active output immediately.
pub fn set_muted(muted: bool) -> bool {
    let (result, previous, volume) = with_service(|service| {
        let previous = service.status.muted;
        service.status.muted = muted;
        if let Some(controller) = service.controller.as_mut() {
            service.status.muted = controller.set_muted(muted);
            service.status.playback = controller.poll();
        }
        (service.status.muted, previous, service.status.volume)
    });
    if result != previous {
        kprintln!("[audio] volume={}% muted={}", volume, result);
    }
    result
}

/// Select a discovered output path; returns false and leaves it unchanged if
/// unavailable or the index is out of range.
pub fn select_output(index: usize) -> bool {
    let (selected, previous) = with_service(|service| {
        let previous = service.status.selected_output;
        let Some(controller) = service.controller.as_mut() else {
            return (None, previous);
        };
        if controller.select_output(index).is_err() {
            return (None, previous);
        }
        let state = controller.state();
        service.status.selected_output = state.output();
        service.status.playback = controller.poll();
        (Some(state.output()), previous)
    });
    match selected {
        Some(selected) => {
            if selected != previous {
                kprintln!("[audio] output selected: {}", selected);
            }
            true
        }
        None => false,
    }
}

/// Current audio snapshot.
pub fn status() -> AudioStatus {
    with_service(|service| {
        if let Some(controller) = service.controller.as_ref() {
            let state = controller.state();
            service.status.volume = state.volume();
            service.status.muted = state.muted();
            service.status.selected_output = state.output();
        }
        service.status
    })
}

/// Read-only capture attachment points. Capture remains disabled by design.
pub fn capture_status() -> CaptureStatus {
    with_service(|service| CaptureStatus {
        points: service.status.capture_points,
        count: service.status.capture_count,
        enabled: false,
    })
}

/// Allocation-free status lines for shell/serial diagnostics.
pub fn write_status(out: &mut dyn fmt::Write) -> fmt::Result {
    let status = status();
    if !status.available {
        return writeln!(
            out,
            "audio: unavailable ({})",
            status.last_error.unwrap_or("not-initialized")
        );
    }
    writeln!(
        out,
        "audio: Intel HDA {:02x}:{:02x}.{} codec={:#010x} volume={}% muted={} output={}/{}",
        status.pci_bus,
        status.pci_device,
        status.pci_function,
        status.codec_vendor_id,
        status.volume,
        status.muted,
        status.selected_output,
        status.output_count
    )?;
    for (index, output) in status.outputs[..status.output_count].iter().enumerate() {
        writeln!(
            out,
            "  output {}: {}{}",
            index,
            output.label,
            if index == status.selected_output {
                " [selected]"
            } else {
                ""
            }
        )?;
    }
    writeln!(
        out,
        "  playback: {:?}; capture: disabled ({} advertised ADC point(s))",
        status.playback, status.capture_count
    )
}

/// Ready-made `rustos_gui::system::AudioInfo` for System Settings and
/// System Properties. The GUI refresh calls this through
/// `ui.set_audio(...)` and dispatches queued `SystemAction`s through
/// [`apply_system_action`]; unavailable devices keep controls disabled.
#[cfg(feature = "gui")]
pub fn system_audio_info() -> rustos_gui::system::AudioInfo {
    use core::fmt::Write as _;
    use rustos_gui::system::{AudioInfo, FixedStr};
    let st = status();
    let mut info = AudioInfo::new();
    info.initialized = st.initialized;
    info.available = st.available;
    let mut controller = FixedStr::<40>::empty();
    if st.available {
        let _ = write!(
            controller,
            "Intel HDA {:04x}:{:04x}",
            st.pci_vendor, st.pci_device_id
        );
    } else if st.initialized {
        controller = FixedStr::new("Unavailable");
    }
    info.controller = controller;
    info.volume = st.volume;
    info.muted = st.muted;
    if st.available {
        for output in st.outputs.iter().take(st.output_count) {
            info.push_output(output.label, "output");
        }
        if info.output_count > 0 {
            info.selected = Some(st.selected_output as u8);
        }
    }
    info.state = FixedStr::new(if !st.available {
        "unavailable"
    } else if matches!(st.playback, PlaybackStatus::Playing { .. }) {
        "playing"
    } else {
        "idle"
    });
    info
}

/// Apply audio-related `SystemAction`s emitted by Settings/Properties.
/// Returns `false` for non-audio actions (for example microphone/camera).
#[cfg(feature = "gui")]
pub fn apply_system_action(action: rustos_gui::system::SystemAction) -> bool {
    use rustos_gui::system::SystemAction;
    match action {
        SystemAction::SetVolume(percent) => {
            set_volume(percent);
            true
        }
        SystemAction::SetMuted(muted) => {
            set_muted(muted);
            true
        }
        SystemAction::SelectAudioOutput(Some(index)) => {
            let _ = select_output(index as usize);
            true
        }
        // There is no "no output" state while HDA is enabled; ignore the
        // optional clear without disturbing a valid selection.
        SystemAction::SelectAudioOutput(None) => true,
        _ => false,
    }
}
