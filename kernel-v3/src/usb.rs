// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Kernel adapter for the native xHCI/USB stack.
//!
//! Probes vendor-neutral PCI class `0c:03:30`, maps each controller BAR into
//! the kernel page tables, allocates one physically contiguous identity-mapped
//! DMA block per controller and enumerates HID/UVC devices. Runtime ownership
//! moves to `usb_worker`, which polls HID and prefetches UVC on an AP (or the
//! single-core inline fallback) and serializes capture control transfers.

use core::fmt;

use rustos_console::serial_println;
use rustos_drivers::{HardwareId, ResourceSet, UsbId};
use rustos_gui::input::{Buttons, Key, MousePacket};
use rustos_kernel_v3::frame::FrameAllocator;
use rustos_kernel_v3::paging::{AddressSpace, PageFlags, PAGE_SIZE};
use rustos_usb::dma::{DmaRegion, DMA_REGION_SIZE};
use rustos_usb::hid::{HidEvent, HidKey};
use rustos_usb::pci::{self, PciAddress, XhciPciDevice};
use rustos_usb::xhci::{DeviceInfo, XhciController};
use rustos_usb::UsbError;

/// Two independent controllers are enough for the QEMU/multi-controller
/// profiles while keeping the static adapter footprint bounded.
pub const MAX_CONTROLLERS: usize = 2;
pub const MAX_RECORDS: usize = 16;
const MAX_PCI_CANDIDATES: usize = 4;
const XHCI_BAR_MAP_LEN: u64 = 64 * 1024;
const DMA_PAGES: usize = DMA_REGION_SIZE / 4096;

/// Device snapshot exported for the `drivers` registry adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UsbDeviceRecord {
    /// Controller index in this service (usable as a bus discriminator).
    pub controller: u8,
    /// xHCI slot / USB address.
    pub slot_id: u8,
    pub port: u8,
    pub speed: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub config_value: u8,
    pub has_keyboard: bool,
    pub has_mouse: bool,
    pub has_absolute_pointer: bool,
    pub has_uvc: bool,
}

impl UsbDeviceRecord {
    pub const fn bus(&self) -> u8 {
        self.controller
    }

    pub const fn address(&self) -> u8 {
        self.slot_id
    }
}

/// Event consumed by the GUI main loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Key {
        key: Key,
        shift: bool,
        ctrl: bool,
    },
    Mouse(MousePacket),
    Absolute {
        x: i32,
        y: i32,
        buttons: Buttons,
        wheel: i8,
    },
}

pub struct UsbService {
    controllers: [Option<XhciController>; MAX_CONTROLLERS],
    last_revisions: [u32; MAX_CONTROLLERS],
    poll_cursor: usize,
    pci_candidates: usize,
    initialized_controllers: usize,
    records: [UsbDeviceRecord; MAX_RECORDS],
    record_count: usize,
    registry_indices: [Option<usize>; MAX_RECORDS],
    width: u32,
    height: u32,
    has_keyboard: bool,
    has_mouse: bool,
    has_pointer: bool,
    has_uvc: bool,
    key_events: u32,
    mouse_events: u32,
    absolute_events: u32,
}

impl UsbService {
    /// Probe all xHCI PCI candidates and bring up up to [`MAX_CONTROLLERS`].
    /// Absence of hardware is a supported, non-fatal outcome.
    pub fn probe<'frames>(
        space: &mut AddressSpace<&'frames mut FrameAllocator<'static>>,
        width: u32,
        height: u32,
    ) -> Self {
        let mut service = Self {
            controllers: core::array::from_fn(|_| None),
            last_revisions: [0; MAX_CONTROLLERS],
            poll_cursor: 0,
            pci_candidates: 0,
            initialized_controllers: 0,
            records: [UsbDeviceRecord::default(); MAX_RECORDS],
            record_count: 0,
            registry_indices: [None; MAX_RECORDS],
            width: width.max(1),
            height: height.max(1),
            has_keyboard: false,
            has_mouse: false,
            has_pointer: false,
            has_uvc: false,
            key_events: 0,
            mouse_events: 0,
            absolute_events: 0,
        };
        let blank = XhciPciDevice {
            address: PciAddress::new(0, 0, 0),
            vendor_id: 0,
            device_id: 0,
            revision: 0,
            bar0: 0,
        };
        let mut candidates = [blank; MAX_PCI_CANDIDATES];
        let (found, stored) = pci::scan_xhci(&mut candidates);
        service.pci_candidates = found;
        serial_println!(
            "[usb] xHCI PCI scan: {} candidate(s), {} retained (class 0c:03:30, vendor-neutral)",
            found,
            stored
        );
        if found == 0 || stored == 0 {
            serial_println!("[usb] xHCI unavailable: 0 PCI candidates (USB disabled safely)");
            crate::drivers::set_owner_ready(crate::drivers::Owner::Usb, false);
            return service;
        }
        let mmio_flags = PageFlags::WRITABLE
            .union(PageFlags::NO_EXECUTE)
            .union(PageFlags::CACHE_DISABLE);
        let dma_flags = PageFlags::WRITABLE.union(PageFlags::NO_EXECUTE);
        for (candidate_index, candidate) in candidates[..stored].iter().enumerate() {
            if service.initialized_controllers >= MAX_CONTROLLERS {
                serial_println!(
                    "[usb] more than {} xHCI controllers present; remaining candidates not attached",
                    MAX_CONTROLLERS
                );
                break;
            }
            serial_println!(
                "[usb] xHCI PCI {:02x}:{:02x}.{} vendor={:04x} device={:04x} rev={:02x} BAR0={:#x}",
                candidate.address.bus,
                candidate.address.device,
                candidate.address.function,
                candidate.vendor_id,
                candidate.device_id,
                candidate.revision,
                candidate.bar0
            );
            let bar = candidate.bar0;
            if bar == 0 || bar & (PAGE_SIZE - 1) != 0 {
                serial_println!("[usb] xHCI candidate {} rejected: invalid BAR0", candidate_index);
                continue;
            }
            let command = match pci::enable_controller(candidate.address) {
                Ok(command) => command,
                Err(error) => {
                    serial_println!("[usb] PCI enable failed: {}", error);
                    continue;
                }
            };
            serial_println!(
                "[usb] PCI command={:#06x} (memory + bus master, INTx disabled)",
                command
            );
            let map_end = match bar
                .checked_add(XHCI_BAR_MAP_LEN)
                .and_then(|end| end.checked_add(PAGE_SIZE - 1))
            {
                Some(end) => end & !(PAGE_SIZE - 1),
                None => {
                    serial_println!("[usb] xHCI BAR address overflow");
                    continue;
                }
            };
            let map_len = map_end - bar;
            let bar_changed = match space.remap_identity_range(bar, map_len, mmio_flags) {
                Ok(changed) => changed,
                Err(error) => {
                    serial_println!("[usb] xHCI BAR map failed: {:?}", error);
                    continue;
                }
            };
            if bar_changed {
                // SAFETY: the boot identity map covers this code and stack;
                // the xHCI BAR is mapped during probe before AP workers use
                // it, and a CR3 reload invalidates any stale WB/huge mapping.
                unsafe { crate::arch::write_cr3(crate::arch::read_cr3()) };
            }
            if space.translate(bar) != Some(bar) {
                serial_println!("[usb] xHCI BAR map verification failed at {:#x}", bar);
                continue;
            }

            let Some(dma_base) = space.frames_mut().alloc_contiguous(DMA_PAGES) else {
                serial_println!("[usb] cannot allocate {}-byte contiguous DMA block", DMA_REGION_SIZE);
                continue;
            };
            if let Err(error) = space.identity_map_range(dma_base, DMA_REGION_SIZE as u64, dma_flags) {
                serial_println!("[usb] DMA identity map failed: {:?}; frames left reserved", error);
                continue;
            }
            if space.translate(dma_base) != Some(dma_base) {
                serial_println!("[usb] DMA mapping verification failed at {:#x}", dma_base);
                continue;
            }
            // SAFETY: DMA frames are owned here until shutdown, are identity
            // mapped in the active kernel page tables and never freed.
            let region = unsafe {
                DmaRegion::new(dma_base as *mut u8, dma_base, DMA_REGION_SIZE)
            };
            // SAFETY: BAR is mapped for 64 KiB and DMA region stays live.
            let mut controller = match unsafe {
                XhciController::new(bar as *mut u8, XHCI_BAR_MAP_LEN as usize, region)
            } {
                Ok(controller) => controller,
                Err(error) => {
                    serial_println!(
                        "[usb] xHCI {:02x}:{:02x}.{} init failed: {}",
                        candidate.address.bus,
                        candidate.address.device,
                        candidate.address.function,
                        error
                    );
                    continue;
                }
            };
            let (connected, added) = controller.enumerate_ports();
            let info = controller.info();
            serial_println!(
                "[usb] xHCI ready: v{:04x} slots={}/{} intrs={} ports={}/{} ctx={} ac64={} scratch={} dma={}KiB connected={} enumerated={} cmd={}",
                info.hci_version,
                info.max_slots_enabled,
                info.max_slots,
                info.max_interrupters,
                info.active_ports,
                info.max_ports,
                info.context_size,
                info.ac64 as u8,
                info.scratchpads,
                info.dma_used / 1024,
                connected,
                added,
                controller.command_count()
            );
            for error in controller.enumeration_errors().iter().flatten() {
                serial_println!(
                    "[usb] port {} enumeration failed: {}",
                    error.port,
                    error.error
                );
            }
            let mut controller_devices = 0usize;
            for device in controller.devices() {
                controller_devices += 1;
                log_device(device);
            }
            if controller_devices == 0 {
                serial_println!(
                    "[usb] xHCI {:02x}:{:02x}.{} ready with 0 USB devices",
                    candidate.address.bus,
                    candidate.address.device,
                    candidate.address.function
                );
            }
            let revision = controller.topology_revision();
            service.last_revisions[service.initialized_controllers] = revision;
            service.controllers[service.initialized_controllers] = Some(controller);
            service.initialized_controllers += 1;
        }

        service.refresh_topology(false);

        let devices = service.record_count;
        serial_println!(
            "[usb] summary: pci_candidates={} controllers={}/{} devices={} keyboard={} mouse={} pointer={} uvc={}",
            service.pci_candidates,
            service.initialized_controllers,
            MAX_CONTROLLERS,
            devices,
            service.has_keyboard as u8,
            service.has_mouse as u8,
            service.has_pointer as u8,
            service.has_uvc as u8
        );
        if service.initialized_controllers == 0 {
            serial_println!("[usb] xHCI unavailable: no controller initialized");
        }
        crate::drivers::set_owner_ready(
            crate::drivers::Owner::Usb,
            service.initialized_controllers > 0,
        );
        service
    }

    fn rebuild_topology(&mut self) {
        let mut records = [UsbDeviceRecord::default(); MAX_RECORDS];
        let mut record_count = 0usize;
        let mut has_keyboard = false;
        let mut has_mouse = false;
        let mut has_pointer = false;
        let mut has_uvc = false;
        for (controller_index, controller) in self.controllers.iter().enumerate() {
            let Some(controller) = controller else { continue };
            for device in controller.devices() {
                if record_count < MAX_RECORDS {
                    let (class_code, subclass, protocol) = primary_class(device);
                    records[record_count] = UsbDeviceRecord {
                        controller: controller_index as u8,
                        slot_id: device.slot_id,
                        port: device.port,
                        speed: device.speed,
                        vendor_id: device.vendor_id,
                        product_id: device.product_id,
                        class_code,
                        subclass,
                        protocol,
                        config_value: device.config_value,
                        has_keyboard: device.has_keyboard,
                        has_mouse: device.has_mouse,
                        has_absolute_pointer: device.has_absolute_pointer,
                        has_uvc: device.has_uvc,
                    };
                    record_count += 1;
                }
                has_keyboard |= device.has_keyboard;
                has_mouse |= device.has_mouse || device.has_absolute_pointer;
                has_pointer |= device.has_absolute_pointer;
                has_uvc |= device.has_uvc;
            }
        }
        self.records = records;
        self.record_count = record_count;
        self.has_keyboard = has_keyboard;
        self.has_mouse = has_mouse;
        self.has_pointer = has_pointer || has_mouse;
        self.has_uvc = has_uvc;
    }

    fn sync_driver_registry(&mut self) {
        for slot in self.registry_indices.iter_mut() {
            if let Some(index) = slot.take() {
                let _ = crate::drivers::remove_device(index);
            }
        }
        for index in 0..self.record_count {
            let record = self.records[index];
            let id = HardwareId::Usb(UsbId::new(
                record.controller,
                record.slot_id,
                record.vendor_id,
                record.product_id,
                record.class_code,
                record.subclass,
                record.protocol,
            ));
            if let Ok(registry_index) =
                crate::drivers::register_device(id, ResourceSet::new(), "usb-enum")
            {
                self.registry_indices[index] = Some(registry_index);
            }
        }
    }

    fn refresh_topology(&mut self, log_changes: bool) {
        let old_devices = self.record_count;
        let old_keyboard = self.has_keyboard;
        let old_mouse = self.has_mouse;
        let old_pointer = self.has_pointer;
        let old_uvc = self.has_uvc;
        self.rebuild_topology();
        let changed = old_devices != self.record_count
            || old_keyboard != self.has_keyboard
            || old_mouse != self.has_mouse
            || old_pointer != self.has_pointer
            || old_uvc != self.has_uvc;
        if log_changes && changed {
            serial_println!(
                "[usb] hotplug update: devices {} -> {}, keyboard {} -> {}, mouse {} -> {}, pointer {} -> {}, uvc {} -> {}",
                old_devices,
                self.record_count,
                old_keyboard as u8,
                self.has_keyboard as u8,
                old_mouse as u8,
                self.has_mouse as u8,
                old_pointer as u8,
                self.has_pointer as u8,
                old_uvc as u8,
                self.has_uvc as u8
            );
            for record in self.devices() {
                serial_println!(
                    "[usb] device now: usb{}:{} {:04x}:{:04x} class={:02x}/{:02x}/{:02x} kbd={} mouse={} abs={} uvc={}",
                    record.controller,
                    record.slot_id,
                    record.vendor_id,
                    record.product_id,
                    record.class_code,
                    record.subclass,
                    record.protocol,
                    record.has_keyboard as u8,
                    record.has_mouse as u8,
                    record.has_absolute_pointer as u8,
                    record.has_uvc as u8
                );
            }
        }
        self.sync_driver_registry();
    }

    pub fn poll(&mut self) -> Option<Event> {
        for offset in 0..MAX_CONTROLLERS {
            let index = (self.poll_cursor + offset) % MAX_CONTROLLERS;
            let mut hid = None;
            let mut revision_changed = false;
            if let Some(controller) = self.controllers[index].as_mut() {
                hid = controller.poll_hid_event();
                let revision = controller.topology_revision();
                if revision != self.last_revisions[index] {
                    self.last_revisions[index] = revision;
                    revision_changed = true;
                }
            }
            if revision_changed {
                self.refresh_topology(true);
            }
            if let Some(hid) = hid {
                self.poll_cursor = (index + 1) % MAX_CONTROLLERS;
                return Some(self.map_hid_event(hid));
            }
        }
        self.poll_cursor = (self.poll_cursor + 1) % MAX_CONTROLLERS;
        None
    }

    fn map_hid_event(&mut self, event: HidEvent) -> Event {
        match event {
            HidEvent::Key {
                key,
                shift,
                ctrl,
                alt,
            } => {
                let key = map_key(key);
                self.key_events = self.key_events.saturating_add(1);
                Event::Key { key, shift, ctrl }
            }
            HidEvent::Mouse {
                dx,
                dy,
                wheel,
                buttons,
            } => {
                self.mouse_events = self.mouse_events.saturating_add(1);
                Event::Mouse(MousePacket {
                    dx,
                    dy,
                    wheel,
                    buttons: map_buttons(buttons),
                    overflow: false,
                })
            }
            HidEvent::Absolute {
                x,
                y,
                min_x,
                max_x,
                min_y,
                max_y,
                buttons,
                wheel,
            } => {
                self.absolute_events = self.absolute_events.saturating_add(1);
                let px = scale_axis(x, min_x, max_x, self.width);
                let py = scale_axis(y, min_y, max_y, self.height);
                Event::Absolute {
                    x: px,
                    y: py,
                    buttons: map_buttons(buttons),
                    wheel,
                }
            }
        }
    }

    pub fn has_keyboard(&self) -> bool {
        self.has_keyboard
    }

    /// Update the absolute-pointer scaling extents after a display-mode
    /// change. The next HID report is mapped into the new screen; relative
    /// mice and keyboards are unaffected.
    pub fn set_display_size(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
    }

    pub fn has_mouse(&self) -> bool {
        self.has_mouse
    }

    pub fn has_pointer(&self) -> bool {
        self.has_mouse || self.has_pointer
    }

    pub fn has_uvc(&self) -> bool {
        self.has_uvc
    }

    pub fn controller_count(&self) -> usize {
        self.initialized_controllers
    }

    pub fn device_count(&self) -> usize {
        self.record_count
    }

    pub fn pci_candidates(&self) -> usize {
        self.pci_candidates
    }

    pub fn devices(&self) -> &[UsbDeviceRecord] {
        &self.records[..self.record_count]
    }

    pub fn write_status<W: fmt::Write>(&self, out: &mut W) -> fmt::Result {
        writeln!(
            out,
            "USB: pci_candidates={} controllers={} devices={} keyboard={} mouse={} pointer={} uvc={} key_events={} mouse_events={} pointer_events={}",
            self.pci_candidates,
            self.initialized_controllers,
            self.record_count,
            self.has_keyboard as u8,
            self.has_mouse as u8,
            self.has_pointer as u8,
            self.has_uvc as u8,
            self.key_events,
            self.mouse_events,
            self.absolute_events
        )?;
        for controller in self.controllers.iter().flatten() {
            controller.write_status(out)?;
        }
        for record in self.devices() {
            writeln!(
                out,
                "  usb{}:{} {:04x}:{:04x} class={:02x}/{:02x}/{:02x} kbd={} mouse={} abs={} uvc={}",
                record.controller,
                record.slot_id,
                record.vendor_id,
                record.product_id,
                record.class_code,
                record.subclass,
                record.protocol,
                record.has_keyboard as u8,
                record.has_mouse as u8,
                record.has_absolute_pointer as u8,
                record.has_uvc as u8
            )?;
        }
        Ok(())
    }

    pub fn log_status(&self) {
        let mut writer = SerialWriter;
        let _ = self.write_status(&mut writer);
    }

    // --- UVC/capture transport surface ----------------------------------

    /// First UVC-capable slot ID (for the capture adapter).
    pub fn uvc_slot(&self) -> Option<u8> {
        for controller in self.controllers.iter().flatten() {
            if let Some(device) = controller.devices().find(|device| device.has_uvc) {
                return Some(device.slot_id);
            }
        }
        None
    }

    /// Raw configuration descriptor of the UVC device on `slot_id`.
    pub fn uvc_config_descriptor(&self, slot_id: u8) -> Option<&[u8]> {
        for controller in self.controllers.iter().flatten() {
            if let Some(bytes) = controller.uvc_config_descriptor(slot_id) {
                return Some(bytes);
            }
        }
        None
    }

    pub fn uvc_control_in(
        &mut self,
        slot_id: u8,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, UsbError> {
        let controller = self
            .controllers
            .iter_mut()
            .flatten()
            .find(|controller| controller.uvc(slot_id).is_some_and(|uvc| uvc.present()))
            .ok_or(UsbError::NoDevice)?;
        controller.control_in(slot_id, request_type, request, value, index, data)
    }

    pub fn uvc_control_out(
        &mut self,
        slot_id: u8,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, UsbError> {
        let controller = self
            .controllers
            .iter_mut()
            .flatten()
            .find(|controller| controller.uvc(slot_id).is_some_and(|uvc| uvc.present()))
            .ok_or(UsbError::NoDevice)?;
        controller.control_out(slot_id, request_type, request, value, index, data)
    }

    pub fn uvc_set_interface(
        &mut self,
        slot_id: u8,
        interface: u8,
        alternate: u8,
    ) -> Result<(), UsbError> {
        let controller = self
            .controllers
            .iter_mut()
            .flatten()
            .find(|controller| controller.uvc(slot_id).is_some_and(|uvc| uvc.present()))
            .ok_or(UsbError::NoDevice)?;
        controller.uvc_set_interface(slot_id, interface, alternate)
    }

    /// Non-blocking one-payload read from the configured UVC streaming path.
    pub fn uvc_read_payload(
        &mut self,
        slot_id: u8,
        out: &mut [u8],
    ) -> Result<usize, UsbError> {
        let controller = self
            .controllers
            .iter_mut()
            .flatten()
            .find(|controller| controller.uvc(slot_id).is_some_and(|uvc| uvc.present()))
            .ok_or(UsbError::NoDevice)?;
        controller.uvc_read_payload(slot_id, out)
    }

    pub fn uvc_info(&self, slot_id: u8) -> Option<&rustos_usb::uvc::UvcInfo> {
        self.controllers
            .iter()
            .flatten()
            .find_map(|controller| controller.uvc(slot_id))
    }

    pub fn poll_uvc_payload(&mut self, out: &mut [u8]) -> Result<usize, UsbError> {
        let Some(slot) = self.uvc_slot() else {
            return Ok(0);
        };
        self.uvc_read_payload(slot, out)
    }
}

fn map_key(key: HidKey) -> Key {
    match key {
        HidKey::Char(byte) => Key::Char(byte),
        HidKey::Enter => Key::Enter,
        HidKey::Escape => Key::Escape,
        HidKey::Start => Key::Start,
        HidKey::Tab => Key::Tab,
        HidKey::Backspace => Key::Backspace,
        HidKey::Up => Key::Up,
        HidKey::Down => Key::Down,
        HidKey::Left => Key::Left,
        HidKey::Right => Key::Right,
        HidKey::PageUp => Key::PageUp,
        HidKey::PageDown => Key::PageDown,
        HidKey::Home => Key::Home,
        HidKey::End => Key::End,
        HidKey::Delete => Key::Delete,
    }
}

fn map_buttons(mask: u8) -> Buttons {
    Buttons {
        left: mask & 1 != 0,
        right: mask & 2 != 0,
        middle: mask & 4 != 0,
    }
}

fn scale_axis(value: i32, min: i32, max: i32, extent: u32) -> i32 {
    if extent <= 1 || max <= min {
        return 0;
    }
    let span = (max as i64) - (min as i64);
    let relative = (value as i64 - min as i64).clamp(0, span);
    let scaled = relative * (extent as i64 - 1) / span;
    scaled.clamp(0, extent as i64 - 1) as i32
}

/// USB device descriptors of composite HID/UVC devices often leave the
/// device-level class as 0x00/0xEF and put the useful class tuple on the
/// interface. Prefer the UVC or HID interface tuple so the corresponding
/// class adapter can match the registry snapshot; otherwise use the first
/// non-zero interface/device tuple.
fn primary_class(device: &DeviceInfo) -> (u8, u8, u8) {
    let interfaces = &device.interfaces[..device.interface_count.min(device.interfaces.len())];
    if device.has_uvc {
        if let Some(iface) = interfaces.iter().find(|iface| iface.class_code == 0x0e) {
            return (iface.class_code, iface.subclass, iface.protocol);
        }
    }
    if device.has_keyboard || device.has_mouse || device.has_absolute_pointer {
        if let Some(iface) = interfaces.iter().find(|iface| iface.class_code == 0x03) {
            return (iface.class_code, iface.subclass, iface.protocol);
        }
    }
    if device.class_code != 0 {
        return (device.class_code, device.subclass, device.protocol);
    }
    for iface in interfaces {
        if iface.class_code != 0 {
            return (iface.class_code, iface.subclass, iface.protocol);
        }
    }
    (device.class_code, device.subclass, device.protocol)
}

fn log_device(device: &DeviceInfo) {
    serial_println!(
        "[usb] device slot={} port={} speed={} id={:04x}:{:04x} bcdUSB={:04x} class={:02x}/{:02x}/{:02x} cfg={} ifaces={} hid[kbd={} mouse={} abs={} desc={} got={} status={}] uvc={}",
        device.slot_id,
        device.port,
        rustos_usb::xhci::speed_name(device.speed),
        device.vendor_id,
        device.product_id,
        device.bcd_usb,
        device.class_code,
        device.subclass,
        device.protocol,
        device.config_value,
        device.interface_count,
        device.has_keyboard as u8,
        device.has_mouse as u8,
        device.has_absolute_pointer as u8,
        device.hid_report_len,
        device.hid_report_bytes,
        device.hid_status,
        device.has_uvc as u8
    );
    for iface in &device.interfaces[..device.interface_count.min(device.interfaces.len())] {
        serial_println!(
            "[usb]   iface={} alt={} class={:02x}/{:02x}/{:02x} eps={} intr_in_dci={}",
            iface.number,
            iface.alternate,
            iface.class_code,
            iface.subclass,
            iface.protocol,
            iface.endpoint_count,
            iface.interrupt_in_dci
        );
    }
    if device.has_keyboard || device.has_mouse || device.has_absolute_pointer {
        serial_println!(
            "[usb] HID ready: slot={} keyboard={} mouse={} absolute_pointer={} report_len={}",
            device.slot_id,
            device.has_keyboard as u8,
            device.has_mouse as u8,
            device.has_absolute_pointer as u8,
            device.hid_report_len
        );
    }
    if device.hid_status == 4 {
        let len = (device.hid_sample_len as usize).min(device.hid_sample.len());
        let mut text = [b'0'; 160];
        let hex = b"0123456789abcdef";
        for index in 0..len {
            let byte = device.hid_sample[index];
            text[index * 2] = hex[(byte >> 4) as usize];
            text[index * 2 + 1] = hex[(byte & 0xf) as usize];
        }
        if let Ok(rendered) = core::str::from_utf8(&text[..len * 2]) {
            serial_println!("[usb] hid report descriptor raw: {}", rendered);
        }
    }
}

struct SerialWriter;

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for (index, part) in text.split('\n').enumerate() {
            if index > 0 {
                rustos_console::serial::write_str("\r\n");
            }
            if !part.is_empty() {
                rustos_console::serial::write_str(part);
            }
        }
        Ok(())
    }
}
