//! Kernel-facing WLAN adapter.
//!
//! This module deliberately uses only the synthetic AX200/USB model. It does
//! not access PCI configuration ports, map a physical BAR, touch a radio or
//! scan for networks. The native AX200 state machine in `rustos-wifi` is
//! exercised end to end through its MMIO/DMA seams against deterministic
//! virtual hardware; the result is clearly labelled as a virtual model in
//! system properties.
//!
//! Physical transport bring-up is a separate future step. Until a caller
//! invokes `rustos_wifi::driver_contract::set_native_brought_up(true)` after
//! a real bring-up, the registered AX200 driver contract declines physical
//! AX200 functions, so the generic driver registry cannot overstate support.

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use rustos_wifi::driver::{FirmwareStatus, WlanState};
use rustos_wifi::inventory::{WlanDeviceInfo, WlanInventory};
#[cfg(any(feature = "gui", test))]
use rustos_wifi::properties::EthernetCarrier;
use rustos_wifi::properties::{EthernetProperty, NetworkProperties, WlanLinkProperty};
use rustos_wifi::virtual_model::{
    MODEL_PCI_ADDRESS, synthetic_ax200_pci_config, synthetic_control_snapshot,
    synthetic_usb_rtl8188eu,
};
use rustos_wifi::{VirtualSelftest, WlanAdapterProperty, WlanLinkSnapshot};

const CACHE_VALID: u64 = 1 << 63;
static SELFTEST_CACHE: AtomicU64 = AtomicU64::new(0);

fn pack_selftest(summary: &VirtualSelftest) -> u64 {
    let mut bits = CACHE_VALID;
    let flags = [
        summary.ax200_probed,
        summary.firmware_requested,
        summary.context_info_valid,
        summary.firmware_booted,
        summary.dma_released,
        summary.rfkill_blocked,
        summary.bad_image_rejected,
        summary.hardware_timeout_detected,
        summary.firmware_fault_detected,
        summary.dma_rollback_clean,
        summary.usb_wlan_recognized,
        summary.usb_bluetooth_rejected,
        summary.ethernet_via_host_wifi_not_wlan,
        summary.discovery_ready,
        summary.scan_completed,
        summary.connect_associated,
        summary.protected_connect_rejected,
        summary.physical_control_refused,
        summary.passed,
    ];
    for (index, flag) in flags.iter().enumerate() {
        if *flag {
            bits |= 1 << index;
        }
    }
    bits
}

fn unpack_selftest(bits: u64) -> VirtualSelftest {
    let flag = |index: u8| bits & (1 << index) != 0;
    VirtualSelftest {
        ax200_probed: flag(0),
        firmware_requested: flag(1),
        context_info_valid: flag(2),
        firmware_booted: flag(3),
        dma_released: flag(4),
        rfkill_blocked: flag(5),
        bad_image_rejected: flag(6),
        hardware_timeout_detected: flag(7),
        firmware_fault_detected: flag(8),
        dma_rollback_clean: flag(9),
        usb_wlan_recognized: flag(10),
        usb_bluetooth_rejected: flag(11),
        ethernet_via_host_wifi_not_wlan: flag(12),
        discovery_ready: flag(13),
        scan_completed: flag(14),
        connect_associated: flag(15),
        protected_connect_rejected: flag(16),
        physical_control_refused: flag(17),
        passed: flag(18),
    }
}

/// Run the deterministic virtual-model selftest once and cache its result.
///
/// This is safe to call during boot with or without WLAN hardware. It never
/// performs physical I/O.
pub fn init() -> VirtualSelftest {
    let cached = SELFTEST_CACHE.load(Ordering::Acquire);
    if cached & CACHE_VALID != 0 {
        return unpack_selftest(cached);
    }
    let summary = rustos_wifi::synthetic_selftest();
    SELFTEST_CACHE.store(pack_selftest(&summary), Ordering::Release);
    summary
}

/// Cached selftest result, running [`init`] if necessary.
pub fn status() -> VirtualSelftest {
    init()
}

/// Build the explicitly virtual WLAN inventory used by QEMU/system
/// properties. It contains one AX200 PCI model (in the state reached by the
/// selftest) and one vendor-specific RTL8188EU USB recognition example.
pub fn virtual_inventory() -> WlanInventory {
    let summary = status();
    let mut inventory = WlanInventory::new();

    let config = synthetic_ax200_pci_config();
    if let Some(index) = inventory.push_pci_at(MODEL_PCI_ADDRESS, &config) {
        if let Some(info) = inventory.get_mut(index) {
            info.virtual_model = true;
            info.driver_state = if summary.firmware_requested
                && summary.context_info_valid
                && summary.firmware_booted
            {
                WlanState::FirmwareBooted
            } else if summary.firmware_requested {
                WlanState::FirmwareRequired
            } else {
                WlanState::Detected
            };
        }
    }

    let (device, config) = synthetic_usb_rtl8188eu();
    if let Some(index) = inventory.push_usb(2, 7, &device, &config) {
        if let Some(info) = inventory.get_mut(index) {
            info.virtual_model = true;
        }
    }
    inventory
}

/// Assemble the network section of system properties: virtual WLAN rows plus
/// whatever Ethernet adapter(s) the NIC/network adapter supplies.
pub fn network_properties(ethernet: &[EthernetProperty]) -> NetworkProperties {
    let link = WlanLinkProperty::new("ax200-model", virtual_link_snapshot());
    NetworkProperties::from_inventory(&virtual_inventory(), ethernet).with_link(link)
}

/// Deterministic discovery/scan/connect snapshot of the virtual model.
/// Physical Wi-Fi adapters remain unsupported for scan/connect.
pub fn virtual_link_snapshot() -> WlanLinkSnapshot {
    synthetic_control_snapshot()
}

/// Write a serial/terminal-safe status block: selftest flags followed by the
/// separate Wi-Fi and Ethernet property rows. Association is virtual only.
pub fn write_status(out: &mut dyn fmt::Write) -> fmt::Result {
    let summary = status();
    writeln!(
        out,
        "[wifi] virtual-model-selftest: {} ({})",
        if summary.passed { "PASS" } else { "FAIL" },
        summary
    )?;
    writeln!(
        out,
        "[wifi] physical-radio=not-accessed firmware=virtual-only association=virtual-model-only"
    )?;
    let snapshot = virtual_link_snapshot();
    write!(out, "[wifi] control-state: ")?;
    snapshot.write_detail(out)?;
    writeln!(out, " (synthetic; no IP data plane)")?;
    writeln!(
        out,
        "[wifi] hardware-limit: physical AX200 scan/connect unsupported (command plane not implemented); physical Wi-Fi not verified"
    )?;
    network_properties(&[]).write_wifi_summary(out)?;
    writeln!(
        out,
        "Ethernet: reported separately by the NIC/net-stack provider (not a WLAN adapter)"
    )
}

/// Short static summary marker for kernel/UI logs.
pub const fn summary_marker(passed: bool) -> &'static str {
    if passed {
        "[wifi] virtual-model selftest PASS; no physical radio, no real scan, physical Wi-Fi not verified"
    } else {
        "[wifi] virtual-model selftest FAIL"
    }
}

/// Compatibility wrapper for a caller that just needs the firmware status of
/// the AX200 model.
pub fn ax200_model_state() -> WlanState {
    virtual_inventory()
        .find_ax200()
        .map_or(WlanState::Detected, |info| info.driver_state)
}

pub fn ax200_model_firmware_status() -> FirmwareStatus {
    virtual_inventory().find_ax200().map_or(
        FirmwareStatus::NotRequested,
        WlanDeviceInfo::firmware_status,
    )
}

/// Mutable access to a virtual WLAN adapter row for a host that wants to
/// annotate selection/settings. No association selector is implemented.
pub fn first_wlan_property() -> Option<WlanAdapterProperty> {
    virtual_inventory()
        .devices()
        .next()
        .map(WlanAdapterProperty::from_device)
}

// ---------------------------------------------------------------------------
// GUI / system-properties bridge (feature `gui`)
// ---------------------------------------------------------------------------

#[cfg(feature = "gui")]
pub fn network_kind_for_ethernet(
    link_up: bool,
    carrier: EthernetCarrier,
) -> rustos_gui::system::NetworkKind {
    use rustos_gui::system::NetworkKind;
    if !link_up {
        return NetworkKind::LinkDown;
    }
    match carrier {
        EthernetCarrier::HostWifi => NetworkKind::EthernetViaWifiHost,
        EthernetCarrier::WiredEthernet | EthernetCarrier::Unknown => NetworkKind::Ethernet,
    }
}

/// Apply an Ethernet NIC snapshot to the shell's `NetworkInfo`.
///
/// This helper never produces `NetworkKind::Wifi`: a guest Ethernet NIC is not
/// a WLAN adapter even when the host carries it over Wi-Fi. When that carrier
/// is known, it becomes `EthernetViaWifiHost` with an explicit note.
#[cfg(feature = "gui")]
pub fn apply_ethernet_transport(
    info: &mut rustos_gui::system::NetworkInfo,
    link_up: bool,
    carrier: EthernetCarrier,
) {
    use rustos_gui::system::FixedStr;
    info.kind = network_kind_for_ethernet(link_up, carrier);
    match (link_up, carrier) {
        (true, EthernetCarrier::HostWifi) => {
            info.detail = FixedStr::new("Ethernet via host Wi-Fi, not WLAN");
        }
        (false, EthernetCarrier::HostWifi) => {
            info.detail = FixedStr::new("Ethernet via host Wi-Fi; link down");
        }
        (true, EthernetCarrier::Unknown) if info.detail.is_empty() => {
            info.detail = FixedStr::new("Ethernet; host transport unknown");
        }
        _ => {}
    }
}

/// Append clearly-labelled virtual WLAN model entries to a shell device
/// registry. They are useful in QEMU where no physical WLAN exists; name,
/// bus and state all say "virtual model"/"synthetic" so they cannot be
/// mistaken for attached hardware.
#[cfg(feature = "gui")]
pub fn append_virtual_device_entries(registry: &mut rustos_gui::system::DeviceRegistry) -> usize {
    use rustos_gui::system::{DeviceClass, DeviceEntry, FixedStr};
    let summary = status();
    let mut added = 0usize;

    let mut ax200 = DeviceEntry::new(
        "Intel AX200 (virtual model)",
        "PCI synthetic",
        DeviceClass::Network,
    );
    ax200.driver = FixedStr::new("rustos-wlan-ax200");
    ax200.state = FixedStr::new(if summary.passed {
        "fw booted; virtual"
    } else {
        "selftest failed"
    });
    ax200.vendor_id = 0x8086;
    ax200.device_id = 0x2723;
    ax200.has_ids = true;
    if registry.push(ax200) {
        added += 1;
    }

    let mut rtl = DeviceEntry::new(
        "Realtek RTL8188EU (model)",
        "USB synthetic",
        DeviceClass::Network,
    );
    rtl.driver = FixedStr::new("recognition only");
    rtl.state = FixedStr::new("no native driver");
    rtl.vendor_id = 0x0bda;
    rtl.device_id = 0x8179;
    rtl.has_ids = true;
    if registry.push(rtl) {
        added += 1;
    }
    if added > 0 {
        registry.initialized = true;
    }
    added
}

/// Build the shell NetworkInfo for the virtual WLAN model. It never claims a
/// physical radio, MAC address, IP address or real network connection.
#[cfg(feature = "gui")]
pub fn virtual_network_info() -> rustos_gui::system::NetworkInfo {
    use rustos_gui::system::{FixedStr, NetworkInfo, NetworkKind};
    let snapshot = virtual_link_snapshot();
    let mut info = NetworkInfo::new();
    info.kind = NetworkKind::Wifi;
    info.interface = FixedStr::new("ax200-model");
    info.has_mac = false;
    info.detail = FixedStr::new(if snapshot.connect.is_connected() {
        "virt: assoc RustOS-Lab; no radio"
    } else {
        "virtual Wi-Fi model; no radio"
    });
    info.lease = FixedStr::new("synthetic; virtual");
    info
}

/// Populate system properties with the virtual WLAN model when no network
/// provider has claimed NetworkInfo yet, and add clearly labelled virtual WLAN
/// entries when the shell device registry is still empty. Existing real
/// Ethernet/net-stack/provider values and device entries are never replaced.
/// Returns true when a displayed value changed.
#[cfg(feature = "gui")]
pub fn apply_system_properties(ui: &mut rustos_gui::Ui) -> bool {
    use rustos_gui::system::NetworkKind;
    let mut changed = false;
    if matches!(ui.system.network.kind, NetworkKind::Unavailable) {
        let info = virtual_network_info();
        if ui.set_network(info) {
            changed = true;
        }
    }
    if !ui.system.devices.initialized && ui.system.devices.count == 0 {
        let mut registry = ui.system.devices;
        if append_virtual_device_entries(&mut registry) > 0 && ui.set_devices(registry) {
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    #[test]
    fn kernel_adapter_selftest_is_cached_and_passes() {
        let first = init();
        let second = status();
        assert_eq!(first, second);
        assert!(first.passed, "{}", first);
        assert!(summary_marker(true).contains("no physical radio"));
        assert!(summary_marker(false).contains("FAIL"));
    }

    #[test]
    fn virtual_inventory_clearly_marks_models_and_never_associates() {
        let inventory = virtual_inventory();
        assert_eq!(inventory.len(), 2);
        let ax = inventory.find_ax200().unwrap();
        assert!(ax.virtual_model);
        assert_eq!(ax.driver_state, WlanState::FirmwareBooted);
        assert!(!ax.driver_state.association_ready());
        assert!(
            inventory
                .devices()
                .all(|info| info.virtual_model && info.status_short().contains("model"))
        );
        assert_eq!(ax200_model_state(), WlanState::FirmwareBooted);
        assert_eq!(ax200_model_firmware_status(), FirmwareStatus::Booted);
        let props = network_properties(&[]);
        let mut rows = [rustos_wifi::PropertyRow {
            section: rustos_wifi::PropertySection::Wifi,
            label: "",
            value: "",
            detail: "",
            detail_2: "",
            is_virtual_model: false,
        }; 4];
        assert_eq!(props.ui_rows(&mut rows), 3);
        assert_eq!(rows[0].label, "ax200-model");
        assert!(rows[0].value.contains("firmware booted"));
        assert_eq!(rows[1].label, "rtl8188eu-model");
        assert_eq!(rows[1].detail, "required (no native driver)");
        assert_eq!(rows[2].label, "wifi-link");
        assert_eq!(rows[2].value, "associated");
        assert_eq!(rows[2].detail, "complete");
        assert!(rows[2].is_virtual_model);
        assert!(rows[2].detail_2.contains("no physical radio"));
    }

    #[test]
    fn property_rows_separate_ethernet_via_host_wifi_from_wlan() {
        let ethernet =
            EthernetProperty::new("eth0", "e1000 (QEMU)", true, EthernetCarrier::HostWifi);
        let mut props = network_properties(&[ethernet]);
        assert_eq!(props.ethernet_count(), 1);
        assert_eq!(props.wlan_count(), 2);
        assert!(props.ethernet_via_host_wifi());
        let mut text = String::new();
        props.write_summary(&mut text).unwrap();
        assert!(text.contains("not a WLAN adapter"));
        assert!(text.contains("virtual model, no physical radio"));

        // Unknown host transport must not turn an Ethernet NIC into WLAN.
        props = network_properties(&[EthernetProperty::new(
            "eth0",
            "e1000",
            true,
            EthernetCarrier::Unknown,
        )]);
        assert!(!props.ethernet_via_host_wifi());
    }

    #[test]
    fn status_writer_reports_flags_and_honest_limits() {
        let mut text = String::new();
        write_status(&mut text).unwrap();
        assert!(text.contains("virtual-model-selftest: PASS"));
        assert!(text.contains("physical-radio=not-accessed"));
        assert!(text.contains("association=virtual-model-only"));
        assert!(text.contains("control-state: discovery=ready"));
        assert!(text.contains("scan=complete results=3 connect=associated"));
        assert!(text.contains("ssid=\"RustOS-Lab\""));
        assert!(text.contains("physical Wi-Fi not verified"));
        assert!(text.contains("Ethernet: reported separately"));
    }

    #[cfg(feature = "gui")]
    #[test]
    fn gui_ethernet_transport_maps_host_wifi_explicitly_and_never_to_wifi() {
        use rustos_gui::system::{NetworkInfo, NetworkKind};
        let mut info = NetworkInfo::new();
        apply_ethernet_transport(&mut info, true, EthernetCarrier::HostWifi);
        assert_eq!(info.kind, NetworkKind::EthernetViaWifiHost);
        assert!(info.detail.as_str().contains("not WLAN"));

        let mut info = NetworkInfo::new();
        apply_ethernet_transport(&mut info, true, EthernetCarrier::Unknown);
        assert_eq!(info.kind, NetworkKind::Ethernet);
        assert_ne!(info.kind, NetworkKind::Wifi);

        let mut info = NetworkInfo::new();
        apply_ethernet_transport(&mut info, false, EthernetCarrier::WiredEthernet);
        assert_eq!(info.kind, NetworkKind::LinkDown);
        assert_eq!(
            network_kind_for_ethernet(true, EthernetCarrier::HostWifi),
            NetworkKind::EthernetViaWifiHost
        );
    }

    #[cfg(feature = "gui")]
    #[test]
    fn gui_virtual_models_are_explicitly_labelled() {
        use rustos_gui::system::DeviceRegistry;
        let mut registry = DeviceRegistry::new();
        assert_eq!(append_virtual_device_entries(&mut registry), 2);
        assert!(registry.initialized);
        let first = registry.entry(0).unwrap();
        assert_eq!(first.name.as_str(), "Intel AX200 (virtual model)");
        assert_eq!(first.bus.as_str(), "PCI synthetic");
        assert_eq!(first.state.as_str(), "fw booted; virtual");
        let second = registry.entry(1).unwrap();
        assert_eq!(second.name.as_str(), "Realtek RTL8188EU (model)");
        assert_eq!(second.bus.as_str(), "USB synthetic");
        assert_eq!(second.state.as_str(), "no native driver");
    }

    #[cfg(feature = "gui")]
    #[test]
    fn gui_system_properties_show_virtual_model_without_overwriting_ethernet() {
        use rustos_gui::Ui;
        use rustos_gui::system::{NetworkInfo, NetworkKind};

        let mut ui = Ui::new(800, 600);
        assert_eq!(ui.system.network.kind, NetworkKind::Unavailable);
        assert!(apply_system_properties(&mut ui));
        assert_eq!(ui.system.network.kind, NetworkKind::Wifi);
        assert_eq!(ui.system.network.interface.as_str(), "ax200-model");
        assert!(ui.system.network.detail.as_str().contains("virt: assoc"));
        assert!(ui.system.network.detail.as_str().contains("no radio"));
        assert_eq!(ui.system.network.lease.as_str(), "synthetic; virtual");
        assert!(!ui.system.network.has_mac);
        assert!(ui.system.network.ipv4.is_none());
        assert!(ui.system.devices.initialized);
        assert_eq!(ui.system.devices.count, 2);
        assert!(!apply_system_properties(&mut ui));

        // A real/provider Ethernet state must never be replaced by the model.
        let mut ui = Ui::new(800, 600);
        let mut ethernet = NetworkInfo::new();
        ethernet.kind = NetworkKind::Ethernet;
        ethernet.interface = rustos_gui::system::FixedStr::new("eth0");
        ui.set_network(ethernet);
        apply_system_properties(&mut ui);
        assert_eq!(ui.system.network.kind, NetworkKind::Ethernet);
        assert_eq!(ui.system.network.interface.as_str(), "eth0");
    }
}
