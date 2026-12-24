//! Bounded WLAN discovery, scan and connection state machines.
//!
//! No hardware access happens here. A ControlBackend supplies asynchronous
//! scan/connect progress; WlanController owns validation, the bounded scan
//! table and visible states. Only the synthetic virtual backend is wired in
//! this wave. Networks that require credentials are rejected with
//! ControlError::CredentialsNotCollected: RustOS never collects passwords.
//! Open-network association in the virtual model is a control-plane link
//! only; there is no IP/DHCP or frame data plane.

use core::fmt;

use crate::driver::WlanState;
use crate::ids::{SupportLevel, WlanChip};
use crate::inventory::WlanInventory;

pub const SSID_MAX: usize = 32;
pub const MAX_SCAN_RESULTS: usize = 16;

/// Fixed-capacity SSID byte string (802.11 allows 0..=32 arbitrary bytes).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ssid {
    bytes: [u8; SSID_MAX],
    len: u8,
}

impl Ssid {
    pub const fn empty() -> Self {
        Self {
            bytes: [0; SSID_MAX],
            len: 0,
        }
    }

    pub fn new(text: &str) -> Option<Self> {
        Self::from_bytes(text.as_bytes())
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > SSID_MAX {
            return None;
        }
        let mut out = Self::empty();
        out.bytes[..bytes.len()].copy_from_slice(bytes);
        out.len = bytes.len() as u8;
        Some(out)
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.bytes()).unwrap_or("<non-UTF8 SSID>")
    }
}

impl Default for Ssid {
    fn default() -> Self {
        Self::empty()
    }
}

impl fmt::Display for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            f.write_str("<hidden>")
        } else {
            f.write_str(self.as_str())
        }
    }
}

impl fmt::Debug for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{}\"", self)
    }
}

/// Wi-Fi frequency band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Ghz2_4,
    Ghz5,
    Ghz6,
}

impl Band {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ghz2_4 => "2.4 GHz",
            Self::Ghz5 => "5 GHz",
            Self::Ghz6 => "6 GHz",
        }
    }
}

/// Security mode advertised by a BSS. Credentials are never accepted here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    Wep,
    Wpa2Psk,
    Wpa3Sae,
    Enterprise,
    Unknown,
}

impl Security {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Wep => "WEP",
            Self::Wpa2Psk => "WPA2-PSK",
            Self::Wpa3Sae => "WPA3-SAE",
            Self::Enterprise => "802.1X",
            Self::Unknown => "unknown",
        }
    }

    pub const fn requires_credentials(self) -> bool {
        !matches!(self, Self::Open)
    }
}

/// One synthetic or firmware-reported BSS entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BssEntry {
    pub ssid: Ssid,
    pub bssid: [u8; 6],
    pub frequency_mhz: u16,
    pub channel: u8,
    pub band: Band,
    pub signal_dbm: i16,
    pub security: Security,
    pub hidden: bool,
}

impl BssEntry {
    pub const fn frequency_band(frequency_mhz: u16) -> Band {
        if frequency_mhz >= 5925 {
            Band::Ghz6
        } else if frequency_mhz >= 4900 {
            Band::Ghz5
        } else {
            Band::Ghz2_4
        }
    }

    pub const fn is_open(&self) -> bool {
        matches!(self.security, Security::Open) && !self.hidden
    }

    pub fn write_detail(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        write!(
            out,
            "ssid=\"{}\" bssid={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} ch={} {} {} dBm security={}{}",
            self.ssid,
            self.bssid[0],
            self.bssid[1],
            self.bssid[2],
            self.bssid[3],
            self.bssid[4],
            self.bssid[5],
            self.channel,
            self.band.as_str(),
            self.signal_dbm,
            self.security.as_str(),
            if self.hidden { " hidden" } else { "" }
        )
    }
}

/// Why a scan/connect operation cannot proceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailableReason {
    NoAdapter,
    RadioBlocked,
    FirmwareRequired,
    FirmwareOnlyNoCommandPlane,
    DriverNotImplemented,
}

impl UnavailableReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoAdapter => "no WLAN adapter",
            Self::RadioBlocked => "radio blocked by RF-kill",
            Self::FirmwareRequired => "firmware required",
            Self::FirmwareOnlyNoCommandPlane => "firmware command plane not implemented",
            Self::DriverNotImplemented => "native WLAN driver not implemented",
        }
    }

    pub const fn limitation(self) -> &'static str {
        match self {
            Self::NoAdapter => "No WLAN controller detected; scan and connect are unavailable.",
            Self::RadioBlocked => "Hardware RF-kill is asserted; scan and connect are unavailable.",
            Self::FirmwareRequired => {
                "Controller firmware is required before scan or connect can start."
            }
            Self::FirmwareOnlyNoCommandPlane => {
                "Physical AX200 bring-up stops after firmware ALIVE: command queues, scan and association are not implemented or verified on hardware."
            }
            Self::DriverNotImplemented => {
                "Controller is recognised from IDs/descriptors; a native scan/connect driver is not implemented."
            }
        }
    }
}

/// Control-plane availability derived from discovered adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlAvailability {
    /// Synthetic model only; no physical radio is accessed.
    VirtualModel,
    /// Physical controller reached firmware boot, but has no command plane.
    PhysicalBringupOnly,
    FirmwareRequired,
    RadioBlocked,
    DriverNotImplemented,
    NoAdapter,
}

impl ControlAvailability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VirtualModel => "virtual-model-only",
            Self::PhysicalBringupOnly => "physical-bringup-only",
            Self::FirmwareRequired => "firmware-required",
            Self::RadioBlocked => "radio-blocked",
            Self::DriverNotImplemented => "driver-not-implemented",
            Self::NoAdapter => "no-adapter",
        }
    }

    pub const fn is_virtual(self) -> bool {
        matches!(self, Self::VirtualModel)
    }

    pub const fn is_available(self) -> bool {
        self.is_virtual()
    }

    pub const fn unavailable_reason(self) -> Option<UnavailableReason> {
        match self {
            Self::VirtualModel => None,
            Self::PhysicalBringupOnly => Some(UnavailableReason::FirmwareOnlyNoCommandPlane),
            Self::FirmwareRequired => Some(UnavailableReason::FirmwareRequired),
            Self::RadioBlocked => Some(UnavailableReason::RadioBlocked),
            Self::DriverNotImplemented => Some(UnavailableReason::DriverNotImplemented),
            Self::NoAdapter => Some(UnavailableReason::NoAdapter),
        }
    }

    pub const fn limitation(self) -> &'static str {
        match self.unavailable_reason() {
            Some(reason) => reason.limitation(),
            None => {
                "Virtual model only: synthetic discovery, scan and open-network association; no physical radio or IP data plane."
            }
        }
    }
}

/// Discovery state for the adapter inventory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryState {
    Idle,
    Probing,
    Ready { adapters: u8, control: ControlAvailability },
    NoAdapter,
    Failed { reason: ControlError },
}

impl DiscoveryState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Probing => "probing",
            Self::Ready { .. } => "ready",
            Self::NoAdapter => "no-adapter",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Scan state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanState {
    Idle,
    Scanning { scan_id: u32 },
    Complete { scan_id: u32, networks: u8 },
    Failed { reason: ControlError },
    Unsupported { reason: UnavailableReason },
}

impl ScanState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Scanning { .. } => "scanning",
            Self::Complete { .. } => "complete",
            Self::Failed { .. } => "failed",
            Self::Unsupported { .. } => "unsupported",
        }
    }

    pub const fn is_scanning(self) -> bool {
        matches!(self, Self::Scanning { .. })
    }

    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Complete { .. })
    }
}

/// Connection/association state. Connected is an L2 association only: this
/// crate has no DHCP client or WLAN frame data plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectState {
    Disconnected,
    Validating { network: u8 },
    Associating { network: u8 },
    Connected { network: u8 },
    Failed { reason: ControlError },
    Unsupported { reason: UnavailableReason },
}

impl ConnectState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Validating { .. } => "validating",
            Self::Associating { .. } => "associating",
            Self::Connected { .. } => "associated",
            Self::Failed { .. } => "failed",
            Self::Unsupported { .. } => "unsupported",
        }
    }

    pub const fn is_connected(self) -> bool {
        matches!(self, Self::Connected { .. })
    }

    pub const fn is_busy(self) -> bool {
        matches!(self, Self::Validating { .. } | Self::Associating { .. })
    }
}

/// Control-plane operation errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlError {
    NoAdapter,
    RadioBlocked,
    FirmwareRequired,
    HardwareUnsupported,
    DiscoveryRequired,
    InvalidArgument,
    BufferTooSmall,
    ScanInProgress,
    ScanNotComplete,
    NetworkNotFound,
    ConnectInProgress,
    AlreadyConnected,
    CredentialsNotCollected,
    UnsupportedSecurity,
    NotConnected,
    Busy,
    BackendFailed,
    BufferFull,
}

impl ControlError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoAdapter => "no-adapter",
            Self::RadioBlocked => "radio-blocked",
            Self::FirmwareRequired => "firmware-required",
            Self::HardwareUnsupported => "hardware-unsupported",
            Self::DiscoveryRequired => "discovery-required",
            Self::InvalidArgument => "invalid-argument",
            Self::BufferTooSmall => "buffer-too-small",
            Self::ScanInProgress => "scan-in-progress",
            Self::ScanNotComplete => "scan-not-complete",
            Self::NetworkNotFound => "network-not-found",
            Self::ConnectInProgress => "connect-in-progress",
            Self::AlreadyConnected => "already-connected",
            Self::CredentialsNotCollected => "credentials-not-collected",
            Self::UnsupportedSecurity => "unsupported-security",
            Self::NotConnected => "not-connected",
            Self::Busy => "busy",
            Self::BackendFailed => "backend-failed",
            Self::BufferFull => "buffer-full",
        }
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<UnavailableReason> for ControlError {
    fn from(reason: UnavailableReason) -> Self {
        match reason {
            UnavailableReason::NoAdapter => Self::NoAdapter,
            UnavailableReason::RadioBlocked => Self::RadioBlocked,
            UnavailableReason::FirmwareRequired => Self::FirmwareRequired,
            UnavailableReason::FirmwareOnlyNoCommandPlane
            | UnavailableReason::DriverNotImplemented => Self::HardwareUnsupported,
        }
    }
}

/// Scan progress returned by a ControlBackend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanProgress {
    Pending,
    Complete,
}

/// Association progress returned by a ControlBackend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectProgress {
    Pending,
    Associating,
    Associated,
}

/// Hardware/firmware control-plane seam.
///
/// A backend must never collect credentials; the controller rejects every
/// non-open network before calling begin_connect. A real Intel/Realtek/etc.
/// backend can implement this later once firmware command queues exist.
pub trait ControlBackend {
    fn begin_scan(&mut self) -> Result<(), ControlError>;
    fn poll_scan(&mut self, out: &mut ScanTable) -> Result<ScanProgress, ControlError>;
    fn begin_connect(&mut self, network: &BssEntry) -> Result<(), ControlError>;
    fn poll_connect(&mut self) -> Result<ConnectProgress, ControlError>;
    fn disconnect(&mut self) -> Result<(), ControlError>;
}

/// Fixed-capacity scan results with BSSID de-duplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanTable {
    slots: [Option<BssEntry>; MAX_SCAN_RESULTS],
    count: usize,
}

impl Default for ScanTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ScanTable {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_SCAN_RESULTS],
            count: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }

    pub fn get(&self, index: usize) -> Option<&BssEntry> {
        if index < self.count {
            self.slots[index].as_ref()
        } else {
            None
        }
    }

    pub fn push(&mut self, entry: BssEntry) -> Result<(), ControlError> {
        for existing in self.entries() {
            if existing.bssid == entry.bssid && existing.ssid == entry.ssid {
                return Ok(());
            }
        }
        if self.count >= MAX_SCAN_RESULTS {
            return Err(ControlError::BufferFull);
        }
        self.slots[self.count] = Some(entry);
        self.count += 1;
        Ok(())
    }

    pub fn entries(&self) -> impl Iterator<Item = &BssEntry> {
        self.slots[..self.count].iter().filter_map(Option::as_ref)
    }

    /// Replace an entry with the same BSSID during a rescan.
    pub fn upsert(&mut self, entry: BssEntry) -> Result<(), ControlError> {
        for slot in &mut self.slots[..self.count] {
            if let Some(existing) = slot {
                if existing.bssid == entry.bssid {
                    *existing = entry;
                    return Ok(());
                }
            }
        }
        self.push(entry)
    }
}

/// Snapshot of WLAN control state for properties and diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WlanLinkSnapshot {
    pub discovery: DiscoveryState,
    pub scan: ScanState,
    pub connect: ConnectState,
    pub availability: ControlAvailability,
    pub network_count: u8,
    pub connected_ssid: Option<Ssid>,
    pub connected_bssid: Option<[u8; 6]>,
    pub connected_security: Option<Security>,
    pub connected_signal_dbm: Option<i16>,
    pub connected_band: Option<Band>,
    pub connected_channel: Option<u8>,
}

impl WlanLinkSnapshot {
    pub const fn discovery_label(&self) -> &'static str {
        self.discovery.as_str()
    }

    pub const fn scan_label(&self) -> &'static str {
        self.scan.as_str()
    }

    pub const fn connect_label(&self) -> &'static str {
        self.connect.as_str()
    }

    pub const fn limitation(&self) -> &'static str {
        self.availability.limitation()
    }

    pub const fn is_virtual(&self) -> bool {
        self.availability.is_virtual()
    }

    pub fn write_detail(&self, out: &mut dyn fmt::Write) -> fmt::Result {
        write!(
            out,
            "discovery={} adapters={} control={} scan={} results={} connect={}",
            self.discovery_label(),
            match self.discovery {
                DiscoveryState::Ready { adapters, .. } => adapters,
                _ => 0,
            },
            self.availability.as_str(),
            self.scan_label(),
            self.network_count,
            self.connect_label()
        )?;
        if let ConnectState::Failed { reason } = self.connect {
            write!(out, " reason={}", reason.as_str())?;
        }
        if let ConnectState::Unsupported { reason } = self.connect {
            write!(out, " reason={}", reason.as_str())?;
        }
        if let ScanState::Unsupported { reason } = self.scan {
            write!(out, " scan_reason={}", reason.as_str())?;
        }
        if let (Some(ssid), Some(bssid), Some(security)) = (
            self.connected_ssid,
            self.connected_bssid,
            self.connected_security,
        ) {
            write!(
                out,
                " ssid=\"{}\" bssid={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} security={}",
                ssid,
                bssid[0],
                bssid[1],
                bssid[2],
                bssid[3],
                bssid[4],
                bssid[5],
                security.as_str()
            )?;
            if let Some(signal) = self.connected_signal_dbm {
                write!(out, " signal={}dBm", signal)?;
            }
            if let (Some(band), Some(channel)) = (self.connected_band, self.connected_channel) {
                write!(out, " band={} ch={}", band.as_str(), channel)?;
            }
        }
        Ok(())
    }
}

/// Determine control-plane availability from discovered adapters.
pub fn control_availability(inventory: &WlanInventory) -> ControlAvailability {
    let mut best = ControlAvailability::NoAdapter;
    let mut rank = 0u8;
    for info in inventory.devices() {
        let (candidate, candidate_rank) = match (info.chip, info.virtual_model, info.driver_state) {
            (Some(WlanChip::IntelAx200), true, WlanState::FirmwareBooted) => {
                (ControlAvailability::VirtualModel, 6)
            }
            (Some(WlanChip::IntelAx200), false, WlanState::FirmwareBooted) => {
                (ControlAvailability::PhysicalBringupOnly, 5)
            }
            (Some(WlanChip::IntelAx200), _, WlanState::FirmwareRequired)
            | (Some(WlanChip::IntelAx200), _, WlanState::FirmwareLoaded) => {
                (ControlAvailability::FirmwareRequired, 4)
            }
            (Some(WlanChip::IntelAx200), _, WlanState::RadioBlocked) => {
                (ControlAvailability::RadioBlocked, 3)
            }
            (Some(_), _, _) => (ControlAvailability::DriverNotImplemented, 2),
            (None, _, _) if info.class_wlan => (ControlAvailability::DriverNotImplemented, 2),
            _ if info.support == Some(SupportLevel::Recognized) => {
                (ControlAvailability::DriverNotImplemented, 2)
            }
            _ => (ControlAvailability::NoAdapter, 0),
        };
        if candidate_rank > rank {
            best = candidate;
            rank = candidate_rank;
        }
    }
    best
}

/// Stateful controller: discovery -> scan -> connect/disconnect.
#[derive(Clone, Copy, Debug)]
pub struct WlanController {
    discovery: DiscoveryState,
    availability: ControlAvailability,
    scan: ScanState,
    connect: ConnectState,
    results: ScanTable,
    scan_sequence: u32,
    connect_index: Option<u8>,
    connected: Option<BssEntry>,
}

impl Default for WlanController {
    fn default() -> Self {
        Self::new()
    }
}

impl WlanController {
    pub const fn new() -> Self {
        Self {
            discovery: DiscoveryState::Idle,
            availability: ControlAvailability::NoAdapter,
            scan: ScanState::Idle,
            connect: ConnectState::Disconnected,
            results: ScanTable::new(),
            scan_sequence: 0,
            connect_index: None,
            connected: None,
        }
    }

    pub const fn discovery_state(&self) -> DiscoveryState {
        self.discovery
    }

    pub const fn scan_state(&self) -> ScanState {
        self.scan
    }

    pub const fn connect_state(&self) -> ConnectState {
        self.connect
    }

    pub const fn availability(&self) -> ControlAvailability {
        self.availability
    }

    pub fn results(&self) -> &ScanTable {
        &self.results
    }

    pub const fn connected_network(&self) -> Option<&BssEntry> {
        self.connected.as_ref()
    }

    pub fn begin_discovery(&mut self) -> DiscoveryState {
        self.discovery = DiscoveryState::Probing;
        self.availability = ControlAvailability::NoAdapter;
        self.scan = ScanState::Idle;
        self.connect = ConnectState::Disconnected;
        self.results.clear();
        self.connect_index = None;
        self.connected = None;
        self.discovery
    }

    pub fn finish_discovery(&mut self, inventory: &WlanInventory) -> DiscoveryState {
        let availability = control_availability(inventory);
        self.availability = availability;
        self.discovery = if inventory.is_empty() {
            DiscoveryState::NoAdapter
        } else {
            DiscoveryState::Ready {
                adapters: inventory.len().min(u8::MAX as usize) as u8,
                control: availability,
            }
        };
        self.scan = ScanState::Idle;
        self.connect = ConnectState::Disconnected;
        self.connect_index = None;
        self.connected = None;
        self.discovery
    }

    fn require_control(&mut self) -> Result<(), (ControlError, UnavailableReason)> {
        match self.discovery {
            DiscoveryState::Probing => Err((
                ControlError::DiscoveryRequired,
                UnavailableReason::NoAdapter,
            )),
            DiscoveryState::Idle => Err((
                ControlError::DiscoveryRequired,
                UnavailableReason::NoAdapter,
            )),
            DiscoveryState::NoAdapter | DiscoveryState::Failed { .. } => {
                Err((ControlError::NoAdapter, UnavailableReason::NoAdapter))
            }
            DiscoveryState::Ready { control, .. } => match control.unavailable_reason() {
                Some(reason) => Err((reason.into(), reason)),
                None => Ok(()),
            },
        }
    }

    pub fn begin_scan(
        &mut self,
        backend: &mut dyn ControlBackend,
    ) -> Result<ScanState, ControlError> {
        if self.connect.is_busy() {
            return Err(ControlError::Busy);
        }
        if self.scan.is_scanning() {
            return Err(ControlError::ScanInProgress);
        }
        if let Err((error, reason)) = self.require_control() {
            self.scan = ScanState::Unsupported { reason };
            return Err(error);
        }
        self.scan_sequence = self.scan_sequence.wrapping_add(1).max(1);
        self.results.clear();
        self.scan = ScanState::Scanning {
            scan_id: self.scan_sequence,
        };
        if let Err(error) = backend.begin_scan() {
            self.scan = ScanState::Failed { reason: error };
            return Err(error);
        }
        Ok(self.scan)
    }

    pub fn poll_scan(
        &mut self,
        backend: &mut dyn ControlBackend,
    ) -> Result<ScanState, ControlError> {
        let ScanState::Scanning { scan_id } = self.scan else {
            return Ok(self.scan);
        };
        match backend.poll_scan(&mut self.results) {
            Ok(ScanProgress::Pending) => Ok(self.scan),
            Ok(ScanProgress::Complete) => {
                self.scan = ScanState::Complete {
                    scan_id,
                    networks: self.results.len().min(u8::MAX as usize) as u8,
                };
                Ok(self.scan)
            }
            Err(error) => {
                self.results.clear();
                self.scan = ScanState::Failed { reason: error };
                Err(error)
            }
        }
    }

    pub fn connect_network(
        &mut self,
        network_index: usize,
        backend: &mut dyn ControlBackend,
    ) -> Result<ConnectState, ControlError> {
        if self.scan.is_scanning() {
            return Err(ControlError::ScanInProgress);
        }
        if self.connect.is_busy() {
            return Err(ControlError::ConnectInProgress);
        }
        match self.discovery {
            DiscoveryState::Probing | DiscoveryState::Idle => {
                self.connect = ConnectState::Failed {
                    reason: ControlError::DiscoveryRequired,
                };
                return Err(ControlError::DiscoveryRequired);
            }
            DiscoveryState::NoAdapter | DiscoveryState::Failed { .. } => {
                self.connect = ConnectState::Unsupported {
                    reason: UnavailableReason::NoAdapter,
                };
                return Err(ControlError::NoAdapter);
            }
            DiscoveryState::Ready { control, .. } => {
                if let Some(reason) = control.unavailable_reason() {
                    self.connect = ConnectState::Unsupported { reason };
                    return Err(reason.into());
                }
            }
        }
        let index = u8::try_from(network_index).map_err(|_| ControlError::NetworkNotFound)?;
        let network = *self
            .results
            .get(network_index)
            .ok_or(ControlError::NetworkNotFound)?;
        if self
            .connected
            .is_some_and(|connected| connected.bssid == network.bssid)
        {
            return Err(ControlError::AlreadyConnected);
        }
        if network.security.requires_credentials() || network.hidden {
            let reason = match network.security {
                Security::Wpa2Psk | Security::Wpa3Sae | Security::Enterprise => {
                    ControlError::CredentialsNotCollected
                }
                _ => ControlError::UnsupportedSecurity,
            };
            self.connect_index = None;
            self.connect = ConnectState::Failed { reason };
            return Err(reason);
        }
        self.connect_index = Some(index);
        self.connect = ConnectState::Validating { network: index };
        if let Err(error) = backend.begin_connect(&network) {
            self.connect_index = None;
            self.connect = ConnectState::Failed { reason: error };
            return Err(error);
        }
        Ok(self.connect)
    }

    pub fn poll_connect(
        &mut self,
        backend: &mut dyn ControlBackend,
    ) -> Result<ConnectState, ControlError> {
        if !self.connect.is_busy() {
            return Ok(self.connect);
        }
        let index = self.connect_index.ok_or(ControlError::BackendFailed)?;
        match backend.poll_connect() {
            Ok(ConnectProgress::Pending) => Ok(self.connect),
            Ok(ConnectProgress::Associating) => {
                self.connect = ConnectState::Associating { network: index };
                Ok(self.connect)
            }
            Ok(ConnectProgress::Associated) => {
                let network = *self
                    .results
                    .get(index as usize)
                    .ok_or(ControlError::NetworkNotFound)?;
                self.connected = Some(network);
                self.connect = ConnectState::Connected { network: index };
                Ok(self.connect)
            }
            Err(error) => {
                self.connect_index = None;
                self.connected = None;
                self.connect = ConnectState::Failed { reason: error };
                Err(error)
            }
        }
    }

    pub fn disconnect(
        &mut self,
        backend: &mut dyn ControlBackend,
    ) -> Result<ConnectState, ControlError> {
        if let ConnectState::Unsupported { reason } = self.connect {
            return Err(reason.into());
        }
        if matches!(self.connect, ConnectState::Disconnected) && self.connected.is_none() {
            return Ok(self.connect);
        }
        if let Err(error) = backend.disconnect() {
            self.connect = ConnectState::Failed { reason: error };
            return Err(error);
        }
        self.connected = None;
        self.connect_index = None;
        self.connect = ConnectState::Disconnected;
        Ok(self.connect)
    }

    pub fn snapshot(&self) -> WlanLinkSnapshot {
        let connected = self.connected;
        WlanLinkSnapshot {
            discovery: self.discovery,
            scan: self.scan,
            connect: self.connect,
            availability: self.availability,
            network_count: self.results.len().min(u8::MAX as usize) as u8,
            connected_ssid: connected.map(|bss| bss.ssid),
            connected_bssid: connected.map(|bss| bss.bssid),
            connected_security: connected.map(|bss| bss.security),
            connected_signal_dbm: connected.map(|bss| bss.signal_dbm),
            connected_band: connected.map(|bss| bss.band),
            connected_channel: connected.map(|bss| bss.channel),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::WlanInventory;
    use crate::pci::{PciAddress, PciConfig};
    use std::string::String;

    struct FakeBackend {
        scan_polls: u8,
        connect_polls: u8,
        entries: [BssEntry; 3],
        disconnected: bool,
    }

    impl FakeBackend {
        fn new() -> Self {
            let open = BssEntry {
                ssid: Ssid::new("Lab-Open").unwrap(),
                bssid: [0x02, 0, 0, 0, 0, 1],
                frequency_mhz: 2412,
                channel: 1,
                band: Band::Ghz2_4,
                signal_dbm: -40,
                security: Security::Open,
                hidden: false,
            };
            Self {
                scan_polls: 0,
                connect_polls: 0,
                entries: [
                    open,
                    BssEntry {
                        ssid: Ssid::new("Lab-WPA2").unwrap(),
                        bssid: [0x02, 0, 0, 0, 0, 2],
                        frequency_mhz: 5180,
                        channel: 36,
                        band: Band::Ghz5,
                        signal_dbm: -55,
                        security: Security::Wpa2Psk,
                        hidden: false,
                    },
                    BssEntry {
                        ssid: Ssid::empty(),
                        bssid: [0x02, 0, 0, 0, 0, 3],
                        frequency_mhz: 5745,
                        channel: 149,
                        band: Band::Ghz5,
                        signal_dbm: -70,
                        security: Security::Wpa3Sae,
                        hidden: true,
                    },
                ],
                disconnected: false,
            }
        }
    }

    impl ControlBackend for FakeBackend {
        fn begin_scan(&mut self) -> Result<(), ControlError> {
            self.scan_polls = 0;
            Ok(())
        }

        fn poll_scan(&mut self, out: &mut ScanTable) -> Result<ScanProgress, ControlError> {
            if self.scan_polls == 0 {
                self.scan_polls = 1;
                return Ok(ScanProgress::Pending);
            }
            for entry in &self.entries {
                out.upsert(*entry)?;
            }
            Ok(ScanProgress::Complete)
        }

        fn begin_connect(&mut self, network: &BssEntry) -> Result<(), ControlError> {
            if !network.is_open() {
                return Err(ControlError::CredentialsNotCollected);
            }
            self.connect_polls = 0;
            Ok(())
        }

        fn poll_connect(&mut self) -> Result<ConnectProgress, ControlError> {
            self.connect_polls += 1;
            Ok(match self.connect_polls {
                1 => ConnectProgress::Associating,
                _ => ConnectProgress::Associated,
            })
        }

        fn disconnect(&mut self) -> Result<(), ControlError> {
            self.disconnected = true;
            self.connect_polls = 0;
            Ok(())
        }
    }

    fn inventory_with_ax200(virtual_model: bool, state: WlanState) -> WlanInventory {
        let mut bytes = [0u8; 256];
        bytes[0..2].copy_from_slice(&0x8086u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&0x2723u16.to_le_bytes());
        bytes[0x0a] = 0x80;
        bytes[0x0b] = 0x02;
        bytes[0x10..0x14].copy_from_slice(&0xfe00_0000u32.to_le_bytes());
        let mut inv = WlanInventory::new();
        let i = inv
            .push_pci_at(PciAddress::new(0, 12, 0), &PciConfig::from_bytes(bytes))
            .unwrap();
        let info = inv.get_mut(i).unwrap();
        info.virtual_model = virtual_model;
        info.driver_state = state;
        inv
    }

    #[test]
    fn ssid_roundtrip_and_render() {
        let ssid = Ssid::new("RustOS-Lab").unwrap();
        assert_eq!(ssid.as_str(), "RustOS-Lab");
        assert_eq!(format!("{}", ssid), "RustOS-Lab");
        assert_eq!(format!("{}", Ssid::empty()), "<hidden>");
        assert!(Ssid::from_bytes(&[b'x'; SSID_MAX + 1]).is_none());
        assert_eq!(Ssid::from_bytes(&[b'x'; SSID_MAX]).unwrap().len(), SSID_MAX);
    }

    #[test]
    fn discovery_scan_connect_open_cycle_succeeds() {
        let inv = inventory_with_ax200(true, WlanState::FirmwareBooted);
        let mut controller = WlanController::new();
        let mut backend = FakeBackend::new();
        assert_eq!(controller.begin_discovery(), DiscoveryState::Probing);
        assert_eq!(
            controller.finish_discovery(&inv),
            DiscoveryState::Ready {
                adapters: 1,
                control: ControlAvailability::VirtualModel
            }
        );
        assert!(controller.begin_scan(&mut backend).unwrap().is_scanning());
        assert_eq!(controller.scan_state(), ScanState::Scanning { scan_id: 1 });
        assert_eq!(
            controller.poll_scan(&mut backend).unwrap(),
            ScanState::Scanning { scan_id: 1 }
        );
        assert_eq!(
            controller.poll_scan(&mut backend).unwrap(),
            ScanState::Complete {
                scan_id: 1,
                networks: 3
            }
        );
        assert_eq!(controller.results().len(), 3);
        assert!(controller.connect_network(0, &mut backend).is_ok());
        assert_eq!(controller.connect_state(), ConnectState::Validating { network: 0 });
        assert_eq!(
            controller.poll_connect(&mut backend).unwrap(),
            ConnectState::Associating { network: 0 }
        );
        assert_eq!(
            controller.poll_connect(&mut backend).unwrap(),
            ConnectState::Connected { network: 0 }
        );
        let snap = controller.snapshot();
        assert!(snap.connect.is_connected());
        assert_eq!(snap.connected_ssid.unwrap().as_str(), "Lab-Open");
        assert_eq!(snap.network_count, 3);
        assert!(snap.is_virtual());
        let mut text = String::new();
        snap.write_detail(&mut text).unwrap();
        assert!(text.contains("ssid=\"Lab-Open\""));
        assert!(text.contains("control=virtual-model-only"));
        assert_eq!(
            controller.disconnect(&mut backend).unwrap(),
            ConnectState::Disconnected
        );
        assert!(backend.disconnected);
    }

    #[test]
    fn protected_and_hidden_networks_are_rejected_without_collecting_passwords() {
        let inv = inventory_with_ax200(true, WlanState::FirmwareBooted);
        let mut controller = WlanController::new();
        let mut backend = FakeBackend::new();
        controller.begin_discovery();
        controller.finish_discovery(&inv);
        controller.begin_scan(&mut backend).unwrap();
        controller.poll_scan(&mut backend).unwrap();
        controller.poll_scan(&mut backend).unwrap();
        assert_eq!(
            controller.connect_network(1, &mut backend),
            Err(ControlError::CredentialsNotCollected)
        );
        assert_eq!(
            controller.connect_state(),
            ConnectState::Failed {
                reason: ControlError::CredentialsNotCollected
            }
        );
        assert_eq!(
            controller.connect_network(2, &mut backend),
            Err(ControlError::CredentialsNotCollected)
        );
    }

    #[test]
    fn physical_ax200_bringup_reports_scan_connect_unsupported() {
        let inv = inventory_with_ax200(false, WlanState::FirmwareBooted);
        let mut controller = WlanController::new();
        let mut backend = FakeBackend::new();
        controller.begin_discovery();
        assert_eq!(
            controller.finish_discovery(&inv),
            DiscoveryState::Ready {
                adapters: 1,
                control: ControlAvailability::PhysicalBringupOnly
            }
        );
        assert_eq!(
            controller.begin_scan(&mut backend),
            Err(ControlError::HardwareUnsupported)
        );
        assert_eq!(
            controller.scan_state(),
            ScanState::Unsupported {
                reason: UnavailableReason::FirmwareOnlyNoCommandPlane
            }
        );
        assert_eq!(
            controller.connect_network(0, &mut backend),
            Err(ControlError::HardwareUnsupported)
        );
        assert_eq!(
            controller.connect_state(),
            ConnectState::Unsupported {
                reason: UnavailableReason::FirmwareOnlyNoCommandPlane
            }
        );
        let snap = controller.snapshot();
        assert!(!snap.is_virtual());
        assert!(snap.limitation().contains("not implemented or verified on hardware"));
    }

    #[test]
    fn scan_rejects_busy_duplicate_requests_and_empty_inventory_is_honest() {
        let inv = inventory_with_ax200(true, WlanState::FirmwareBooted);
        let mut controller = WlanController::new();
        let mut backend = FakeBackend::new();
        controller.begin_discovery();
        controller.finish_discovery(&inv);
        controller.begin_scan(&mut backend).unwrap();
        assert_eq!(
            controller.begin_scan(&mut backend),
            Err(ControlError::ScanInProgress)
        );
        let mut disconnected = WlanController::new();
        disconnected.begin_discovery();
        assert_eq!(
            disconnected.finish_discovery(&WlanInventory::new()),
            DiscoveryState::NoAdapter
        );
        assert_eq!(
            disconnected.begin_scan(&mut backend),
            Err(ControlError::NoAdapter)
        );
    }

    #[test]
    fn scan_table_dedupes_and_bounds_results() {
        let mut table = ScanTable::new();
        let bss = FakeBackend::new().entries[0];
        assert!(table.push(bss).is_ok());
        assert!(table.push(bss).is_ok());
        assert_eq!(table.len(), 1);
        let mut stronger = bss;
        stronger.signal_dbm = -30;
        table.upsert(stronger).unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.get(0).unwrap().signal_dbm, -30);
        assert!(table.get(1).is_none());
        let mut text = String::new();
        bss.write_detail(&mut text).unwrap();
        assert!(text.contains("Lab-Open"));
        assert!(text.contains("2.4 GHz"));
    }
}
