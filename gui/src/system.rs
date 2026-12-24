//! System settings, device registry and properties state for the shell.
//!
//! This module is host-feedable and does no hardware I/O. Release/driver
//! adapters in `kernel-v3` fill the public snapshot structs with real values
//! through `Ui::set_*`; defaults are explicitly unavailable rather than
//! zero-filled fake metrics. User preferences (audio output/volume/mute and
//! capture device selection) are saved as a small filtered file in the
//! existing persistent `home-fs` tree.

use core::fmt::{self, Write as _};

use rustos_console::Rect;

use crate::geom::{contains, Point};
use crate::layout;
use crate::paint::Painter;
use crate::theme;
use crate::wm::WindowKind;
use crate::{Key, Ui};

/// Fixed-capacity UTF-8 string used in system snapshots and property rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FixedStr<const N: usize> {
    bytes: [u8; N],
    len: u8,
}

impl<const N: usize> FixedStr<N> {
    pub const fn empty() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }

    pub fn new(text: &str) -> Self {
        let mut value = Self::empty();
        value.push_str(text);
        value
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push_str(&mut self, text: &str) {
        for ch in text.chars() {
            let mut encoded = [0u8; 4];
            let bytes = ch.encode_utf8(&mut encoded).as_bytes();
            let start = self.len as usize;
            if start + bytes.len() > N {
                break;
            }
            self.bytes[start..start + bytes.len()].copy_from_slice(bytes);
            self.len += bytes.len() as u8;
        }
    }

    pub fn set(&mut self, text: &str) {
        self.len = 0;
        self.push_str(text);
    }
}

impl<const N: usize> Default for FixedStr<N> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<const N: usize> fmt::Display for FixedStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<const N: usize> fmt::Debug for FixedStr<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl<const N: usize> fmt::Write for FixedStr<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

/// IPv4 address for snapshot display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4(pub [u8; 4]);

impl fmt::Display for Ipv4 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0[0], self.0[1], self.0[2], self.0[3])
    }
}

pub const MAX_AUDIO_OUTPUTS: usize = 6;
pub const MAX_MICROPHONES: usize = 4;
pub const MAX_CAMERAS: usize = 4;
pub const MAX_DEVICES: usize = 32;
pub const ACTION_CAPACITY: usize = 16;
pub const SETTINGS_ROWS: usize = 20;
pub const PROPERTY_ROWS: usize = 25;
pub const SETTINGS_ROW_H: usize = 34;
pub const DEVICE_ROW_H: usize = 42;
pub const PROPERTY_ROW_H: usize = 26;
pub const CAPTURE_ROW_H: usize = 34;

/// Offered display modes. The kernel backend applies only modes the active
/// GOP controller reports as supported; the shell emits the request and
/// never pretends that the framebuffer changed.
pub const DISPLAY_RESOLUTIONS: [(u16, u16); 3] = [(1280, 800), (1600, 900), (1920, 1080)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
    HighContrast,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::Dark, Self::Light, Self::HighContrast];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::HighContrast => "High Contrast",
        }
    }

    pub const fn is_high_contrast(self) -> bool {
        matches!(self, Self::HighContrast)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallpaperChoice {
    Tide,
    Dusk,
}

impl WallpaperChoice {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tide => "Tide",
            Self::Dusk => "Dusk",
        }
    }
}

/// Reserved file in the home tree; hidden from Desktop/Files/Start results.
pub const SETTINGS_FILE: &str = ".rustos-settings";

pub(crate) fn is_internal_home_entry(name: &str) -> bool {
    name == SETTINGS_FILE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuInfo {
    pub vendor: FixedStr<16>,
    pub model: FixedStr<64>,
    pub logical_cores: u16,
    pub known: bool,
}

impl CpuInfo {
    pub const fn new() -> Self {
        Self {
            vendor: FixedStr::empty(),
            model: FixedStr::empty(),
            logical_cores: 0,
            known: false,
        }
    }
}

impl Default for CpuInfo {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryInfo {
    pub valid: bool,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub heap_used_bytes: u64,
    pub heap_total_bytes: u64,
}

impl MemoryInfo {
    pub const fn new() -> Self {
        Self {
            valid: false,
            total_bytes: 0,
            free_bytes: 0,
            heap_used_bytes: 0,
            heap_total_bytes: 0,
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }

    pub fn used_percent(&self) -> Option<u8> {
        if !self.valid || self.total_bytes == 0 {
            return None;
        }
        Some(((self.used_bytes().min(self.total_bytes) * 100) / self.total_bytes) as u8)
    }

    pub fn heap_percent(&self) -> Option<u8> {
        if !self.valid || self.heap_total_bytes == 0 {
            return None;
        }
        Some(
            ((self.heap_used_bytes.min(self.heap_total_bytes) * 100)
                / self.heap_total_bytes) as u8,
        )
    }
}

impl Default for MemoryInfo {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkKind {
    Unavailable,
    NoInterface,
    LinkDown,
    Ethernet,
    Wifi,
    EthernetViaWifiHost,
    Other,
}

impl NetworkKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "Network service unavailable",
            Self::NoInterface => "No network interface",
            Self::LinkDown => "Link down",
            Self::Ethernet => "Ethernet",
            Self::Wifi => "Wi-Fi",
            Self::EthernetViaWifiHost => "Ethernet via host Wi-Fi",
            Self::Other => "Other network",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkInfo {
    pub kind: NetworkKind,
    pub interface: FixedStr<16>,
    pub mac: [u8; 6],
    pub has_mac: bool,
    pub ipv4: Option<Ipv4>,
    pub netmask: Option<Ipv4>,
    pub gateway: Option<Ipv4>,
    pub dns: [Option<Ipv4>; 2],
    pub lease: FixedStr<20>,
    pub detail: FixedStr<40>,
}

impl NetworkInfo {
    pub const fn new() -> Self {
        Self {
            kind: NetworkKind::Unavailable,
            interface: FixedStr::empty(),
            mac: [0; 6],
            has_mac: false,
            ipv4: None,
            netmask: None,
            gateway: None,
            dns: [None, None],
            lease: FixedStr::empty(),
            detail: FixedStr::empty(),
        }
    }

    pub fn no_interface() -> Self {
        let mut info = Self::new();
        info.kind = NetworkKind::NoInterface;
        info
    }

    pub fn link_down() -> Self {
        let mut info = Self::new();
        info.kind = NetworkKind::LinkDown;
        info
    }
}

impl Default for NetworkInfo {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioOutput {
    pub name: FixedStr<36>,
    pub kind: FixedStr<12>,
}

impl AudioOutput {
    pub const EMPTY: Self = Self {
        name: FixedStr::empty(),
        kind: FixedStr::empty(),
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioInfo {
    pub initialized: bool,
    pub available: bool,
    pub controller: FixedStr<40>,
    pub outputs: [AudioOutput; MAX_AUDIO_OUTPUTS],
    pub output_count: u8,
    pub selected: Option<u8>,
    pub volume: u8,
    pub muted: bool,
    pub state: FixedStr<24>,
}

impl AudioInfo {
    pub const fn new() -> Self {
        Self {
            initialized: false,
            available: false,
            controller: FixedStr::empty(),
            outputs: [AudioOutput::EMPTY; MAX_AUDIO_OUTPUTS],
            output_count: 0,
            selected: None,
            volume: 0,
            muted: false,
            state: FixedStr::empty(),
        }
    }

    pub fn push_output(&mut self, name: &str, kind: &str) -> bool {
        let index = self.output_count as usize;
        if index >= MAX_AUDIO_OUTPUTS {
            return false;
        }
        self.outputs[index] = AudioOutput {
            name: FixedStr::new(name),
            kind: FixedStr::new(kind),
        };
        self.output_count += 1;
        true
    }

    pub fn selected_output(&self) -> Option<&AudioOutput> {
        let index = self.selected? as usize;
        (index < self.output_count as usize && index < MAX_AUDIO_OUTPUTS)
            .then(|| &self.outputs[index])
    }
}

impl Default for AudioInfo {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureDevice {
    pub name: FixedStr<36>,
    pub status: FixedStr<20>,
}

impl CaptureDevice {
    pub const EMPTY: Self = Self {
        name: FixedStr::empty(),
        status: FixedStr::empty(),
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureInfo {
    pub initialized: bool,
    pub microphones: [CaptureDevice; MAX_MICROPHONES],
    pub microphone_count: u8,
    pub cameras: [CaptureDevice; MAX_CAMERAS],
    pub camera_count: u8,
    pub microphone_available: bool,
    pub camera_available: bool,
    pub selected_microphone: Option<u8>,
    pub selected_camera: Option<u8>,
    pub microphone_active: bool,
    pub camera_active: bool,
    pub detail: FixedStr<48>,
}

impl CaptureInfo {
    pub const fn new() -> Self {
        Self {
            initialized: false,
            microphones: [CaptureDevice::EMPTY; MAX_MICROPHONES],
            microphone_count: 0,
            cameras: [CaptureDevice::EMPTY; MAX_CAMERAS],
            camera_count: 0,
            microphone_available: false,
            camera_available: false,
            selected_microphone: None,
            selected_camera: None,
            microphone_active: false,
            camera_active: false,
            detail: FixedStr::empty(),
        }
    }

    pub fn push_microphone(&mut self, name: &str, status: &str) -> bool {
        let index = self.microphone_count as usize;
        if index >= MAX_MICROPHONES {
            return false;
        }
        self.microphones[index] = CaptureDevice {
            name: FixedStr::new(name),
            status: FixedStr::new(status),
        };
        self.microphone_count += 1;
        true
    }

    pub fn push_camera(&mut self, name: &str, status: &str) -> bool {
        let index = self.camera_count as usize;
        if index >= MAX_CAMERAS {
            return false;
        }
        self.cameras[index] = CaptureDevice {
            name: FixedStr::new(name),
            status: FixedStr::new(status),
        };
        self.camera_count += 1;
        true
    }

    pub fn selected_microphone(&self) -> Option<&CaptureDevice> {
        let index = self.selected_microphone? as usize;
        (index < self.microphone_count as usize && index < MAX_MICROPHONES)
            .then(|| &self.microphones[index])
    }

    pub fn selected_camera(&self) -> Option<&CaptureDevice> {
        let index = self.selected_camera? as usize;
        (index < self.camera_count as usize && index < MAX_CAMERAS)
            .then(|| &self.cameras[index])
    }
}

impl Default for CaptureInfo {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClass {
    Processor,
    Pci,
    Usb,
    Network,
    Storage,
    Audio,
    Input,
    Display,
    Capture,
    Platform,
    Other,
}

impl DeviceClass {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Processor => "CPU",
            Self::Pci => "PCI",
            Self::Usb => "USB",
            Self::Network => "Network",
            Self::Storage => "Storage",
            Self::Audio => "Audio",
            Self::Input => "Input",
            Self::Display => "Display",
            Self::Capture => "Capture",
            Self::Platform => "Platform",
            Self::Other => "Device",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceEntry {
    pub name: FixedStr<40>,
    pub bus: FixedStr<14>,
    pub driver: FixedStr<24>,
    pub state: FixedStr<18>,
    pub vendor_id: u16,
    pub device_id: u16,
    pub has_ids: bool,
    pub class: DeviceClass,
}

impl DeviceEntry {
    pub const EMPTY: Self = Self {
        name: FixedStr::empty(),
        bus: FixedStr::empty(),
        driver: FixedStr::empty(),
        state: FixedStr::empty(),
        vendor_id: 0,
        device_id: 0,
        has_ids: false,
        class: DeviceClass::Other,
    };

    pub fn new(name: &str, bus: &str, class: DeviceClass) -> Self {
        Self {
            name: FixedStr::new(name),
            bus: FixedStr::new(bus),
            driver: FixedStr::new("No driver"),
            state: FixedStr::new("Unbound"),
            vendor_id: 0,
            device_id: 0,
            has_ids: false,
            class,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceRegistry {
    pub initialized: bool,
    pub entries: [DeviceEntry; MAX_DEVICES],
    pub count: u8,
}

impl DeviceRegistry {
    pub const fn new() -> Self {
        Self {
            initialized: false,
            entries: [DeviceEntry::EMPTY; MAX_DEVICES],
            count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }

    pub fn push(&mut self, entry: DeviceEntry) -> bool {
        let index = self.count as usize;
        if index >= MAX_DEVICES {
            return false;
        }
        self.entries[index] = entry;
        self.count += 1;
        true
    }

    pub fn entry(&self, index: usize) -> Option<&DeviceEntry> {
        (index < self.count as usize && index < MAX_DEVICES).then(|| &self.entries[index])
    }
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Host-applied preference change emitted by interactive Settings controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAction {
    SetVolume(u8),
    SetMuted(bool),
    SelectAudioOutput(Option<u8>),
    SelectMicrophone(Option<u8>),
    SelectCamera(Option<u8>),
    SetMicrophoneEnabled(bool),
    SetCameraEnabled(bool),
    /// Request a framebuffer mode from the kernel/GOP backend. The backend
    /// may reject unsupported modes; the shell does not resize itself.
    SetResolution(u16, u16),
    SetTheme(ThemeMode),
    SetWallpaper(WallpaperChoice),
}

/// Persisted user settings stored in `.rustos-settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsPrefs {
    pub volume: u8,
    pub muted: bool,
    pub audio_output: Option<u8>,
    pub microphone: Option<u8>,
    pub camera: Option<u8>,
    /// Index into [`DISPLAY_RESOLUTIONS`].
    pub resolution: u8,
    pub theme: ThemeMode,
    pub wallpaper: WallpaperChoice,
}

impl SettingsPrefs {
    pub const fn new() -> Self {
        Self {
            volume: 50,
            muted: false,
            audio_output: None,
            microphone: None,
            camera: None,
            resolution: 0,
            theme: ThemeMode::Dark,
            // Fast dark gradient is the default shell wallpaper.  Tide stays
            // selectable in Display & Workspace; avoiding a full-resolution
            // bilinear photo redraw keeps menu open/close responsive.
            wallpaper: WallpaperChoice::Dusk,
        }
    }

    fn encode(&self) -> FixedStr<192> {
        let mut out = FixedStr::new("rustos-settings-v1\n");
        let _ = writeln!(out, "volume={}", self.volume.min(100));
        let _ = writeln!(out, "muted={}", u8::from(self.muted));
        let _ = writeln!(out, "output={}", option_index(self.audio_output));
        let _ = writeln!(out, "microphone={}", option_index(self.microphone));
        let _ = writeln!(out, "camera={}", option_index(self.camera));
        let _ = writeln!(out, "resolution={}", self.resolution.min(2));
        let _ = writeln!(out, "theme={}", match self.theme {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
            ThemeMode::HighContrast => "high-contrast",
        });
        let _ = writeln!(out, "wallpaper={}", match self.wallpaper {
            WallpaperChoice::Tide => "tide",
            WallpaperChoice::Dusk => "dusk",
        });
        out
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let text = core::str::from_utf8(bytes).ok()?;
        let mut lines = text.lines();
        if lines.next()? != "rustos-settings-v1" {
            return None;
        }
        let mut prefs = Self::new();
        let mut seen = 0u8;
        for line in lines {
            if line.is_empty() {
                continue;
            }
            let (key, value) = line.split_once('=')?;
            match key {
                "volume" => {
                    prefs.volume = value.parse().ok().filter(|v| *v <= 100)?;
                    seen |= 1;
                }
                "muted" => {
                    prefs.muted = match value {
                        "0" => false,
                        "1" => true,
                        _ => return None,
                    };
                    seen |= 2;
                }
                "output" => {
                    prefs.audio_output = parse_option_index(value)?;
                    seen |= 4;
                }
                "microphone" => {
                    prefs.microphone = parse_option_index(value)?;
                    seen |= 8;
                }
                "camera" => {
                    prefs.camera = parse_option_index(value)?;
                    seen |= 16;
                }
                "resolution" => {
                    prefs.resolution = value.parse().ok().filter(|v| *v < 3)?;
                }
                "theme" => {
                    prefs.theme = match value {
                        "dark" => ThemeMode::Dark,
                        "light" => ThemeMode::Light,
                        "high-contrast" => ThemeMode::HighContrast,
                        _ => return None,
                    };
                }
                "wallpaper" => {
                    prefs.wallpaper = match value {
                        "tide" => WallpaperChoice::Tide,
                        "dusk" => WallpaperChoice::Dusk,
                        _ => return None,
                    };
                }
                _ => return None,
            }
        }
        (seen == 31).then_some(prefs)
    }
}

impl Default for SettingsPrefs {
    fn default() -> Self {
        Self::new()
    }
}

fn option_index(value: Option<u8>) -> i16 {
    value.map_or(-1, i16::from)
}

fn parse_option_index(value: &str) -> Option<Option<u8>> {
    let parsed: i16 = value.parse().ok()?;
    match parsed {
        -1 => Some(None),
        0..=255 => Some(Some(parsed as u8)),
        _ => None,
    }
}

pub struct SystemState {
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub os_name: FixedStr<24>,
    pub os_version: FixedStr<24>,
    pub kernel: FixedStr<32>,
    pub arch: FixedStr<12>,
    pub network: NetworkInfo,
    pub audio: AudioInfo,
    pub capture: CaptureInfo,
    pub devices: DeviceRegistry,
    pub prefs: SettingsPrefs,
    pub settings_loaded: bool,
    pub settings_file: Option<u16>,
    pub settings_status: FixedStr<40>,
    pub settings_scroll: usize,
    pub settings_focus: usize,
    pub devices_scroll: usize,
    pub devices_selected: usize,
    pub properties_scroll: usize,
    last_cpu_percent: u8,
    actions: [SystemAction; ACTION_CAPACITY],
    action_head: usize,
    action_len: usize,
}

impl SystemState {
    pub fn new() -> Self {
        Self {
            cpu: CpuInfo::new(),
            memory: MemoryInfo::new(),
            os_name: FixedStr::new("RustOS"),
            os_version: FixedStr::new(theme::VERSION),
            kernel: FixedStr::new("kernel-v3"),
            arch: FixedStr::new(if cfg!(target_arch = "x86_64") {
                "x86_64"
            } else {
                "unknown"
            }),
            network: NetworkInfo::new(),
            audio: AudioInfo::new(),
            capture: CaptureInfo::new(),
            devices: DeviceRegistry::new(),
            prefs: SettingsPrefs::new(),
            settings_loaded: false,
            settings_file: None,
            settings_status: FixedStr::empty(),
            settings_scroll: 0,
            settings_focus: 6,
            devices_scroll: 0,
            devices_selected: 0,
            properties_scroll: 0,
            last_cpu_percent: 255,
            actions: [SystemAction::SetMuted(false); ACTION_CAPACITY],
            action_head: 0,
            action_len: 0,
        }
    }

    fn push_action(&mut self, action: SystemAction) {
        if self.action_len == ACTION_CAPACITY {
            self.action_head = (self.action_head + 1) % ACTION_CAPACITY;
            self.action_len -= 1;
        }
        let index = (self.action_head + self.action_len) % ACTION_CAPACITY;
        self.actions[index] = action;
        self.action_len += 1;
    }

    pub fn take_action(&mut self) -> Option<SystemAction> {
        if self.action_len == 0 {
            return None;
        }
        let action = self.actions[self.action_head];
        self.action_head = (self.action_head + 1) % ACTION_CAPACITY;
        self.action_len -= 1;
        Some(action)
    }

}

impl Default for SystemState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemControl {
    SettingsOutputPrev,
    SettingsOutputNext,
    SettingsVolumeDown,
    SettingsVolumeUp,
    SettingsMute,
    SettingsMicPrev,
    SettingsMicNext,
    SettingsMicToggle,
    SettingsCameraPrev,
    SettingsCameraNext,
    SettingsCameraToggle,
    SettingsResolutionPrev,
    SettingsResolutionNext,
    SettingsThemePrev,
    SettingsThemeNext,
    SettingsWallpaperPrev,
    SettingsWallpaperNext,
    DeviceRow(usize),
    OpenSettings,
    OpenDevices,
    OpenProperties,
    OpenAbout,
}

impl SystemControl {
    pub const fn hint(self) -> &'static str {
        match self {
            Self::SettingsOutputPrev => "Previous audio output",
            Self::SettingsOutputNext => "Next audio output",
            Self::SettingsVolumeDown => "Volume down",
            Self::SettingsVolumeUp => "Volume up",
            Self::SettingsMute => "Toggle mute",
            Self::SettingsMicPrev => "Previous microphone",
            Self::SettingsMicNext => "Next microphone",
            Self::SettingsMicToggle => "Toggle microphone capture",
            Self::SettingsCameraPrev => "Previous camera",
            Self::SettingsCameraNext => "Next camera",
            Self::SettingsCameraToggle => "Toggle camera preview",
            Self::SettingsResolutionPrev => "Previous display resolution",
            Self::SettingsResolutionNext => "Next display resolution",
            Self::SettingsThemePrev => "Previous shell theme",
            Self::SettingsThemeNext => "Next shell theme",
            Self::SettingsWallpaperPrev => "Previous desktop wallpaper",
            Self::SettingsWallpaperNext => "Next desktop wallpaper",
            Self::DeviceRow(_) => "Device details",
            Self::OpenSettings => "Open Settings",
            Self::OpenDevices => "Open Device Registry",
            Self::OpenProperties => "Open System Properties",
            Self::OpenAbout => "About RustOS",
        }
    }
}

/// One row in the System Properties window.
#[derive(Clone, Copy)]
pub struct InfoRow {
    pub heading: bool,
    pub label: FixedStr<22>,
    pub value: FixedStr<96>,
}

impl InfoRow {
    fn heading(title: &str) -> Self {
        Self {
            heading: true,
            label: FixedStr::new(title),
            value: FixedStr::empty(),
        }
    }

    fn pair(label: &str, value: &str) -> Self {
        Self {
            heading: false,
            label: FixedStr::new(label),
            value: FixedStr::new(value),
        }
    }
}

pub fn format_bytes(bytes: u64) -> FixedStr<24> {
    let mut out = FixedStr::empty();
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes < KIB {
        let _ = write!(out, "{} B", bytes);
    } else if bytes < MIB {
        let _ = write!(out, "{} KiB", bytes / KIB);
    } else if bytes < GIB {
        let tenths = (bytes * 10 + MIB / 2) / MIB;
        let _ = write!(out, "{}.{} MiB", tenths / 10, tenths % 10);
    } else {
        let tenths = (bytes * 10 + GIB / 2) / GIB;
        let _ = write!(out, "{}.{} GiB", tenths / 10, tenths % 10);
    }
    out
}

pub(crate) fn format_ip(ip: Option<Ipv4>) -> FixedStr<24> {
    match ip {
        Some(ip) => {
            let mut out = FixedStr::empty();
            let _ = write!(out, "{}", ip);
            out
        }
        None => FixedStr::new("Not assigned"),
    }
}

pub(crate) fn format_mac(mac: [u8; 6]) -> FixedStr<20> {
    let mut out = FixedStr::empty();
    let _ = write!(
        out,
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    );
    out
}

pub(crate) fn format_volume(percent: u8, muted: bool) -> FixedStr<24> {
    let mut out = FixedStr::empty();
    if muted {
        let _ = write!(out, "Muted ({}%)", percent.min(100));
    } else {
        let _ = write!(out, "{}%", percent.min(100));
    }
    out
}

pub(crate) fn format_resolution(index: u8) -> FixedStr<24> {
    let (width, height) = DISPLAY_RESOLUTIONS[index.min(2) as usize];
    let mut out = FixedStr::empty();
    let _ = write!(out, "{} x {}", width, height);
    out
}

fn format_cpu_usage(ui: &Ui) -> FixedStr<24> {
    let mut out = FixedStr::empty();
    if ui.desk.monitor.cpu_history().count() == 0 {
        let _ = out.write_str("warming up");
    } else {
        let _ = write!(out, "{}% busy", ui.desk.monitor.cpu_percent());
    }
    out
}

pub(crate) fn selected_audio_text(audio: &AudioInfo) -> FixedStr<40> {
    if !audio.initialized {
        return FixedStr::new("Audio service not connected");
    }
    if !audio.available || audio.output_count == 0 {
        return FixedStr::new("No audio output");
    }
    match audio.selected_output() {
        Some(output) => FixedStr::new(output.name.as_str()),
        None => FixedStr::new("No output selected"),
    }
}

pub(crate) fn selected_capture_text(
    initialized: bool,
    available: bool,
    device: Option<&CaptureDevice>,
    kind: &str,
) -> FixedStr<48> {
    if !initialized {
        return FixedStr::new("Capture service not connected");
    }
    if !available {
        return {
            let mut out = FixedStr::empty();
            let _ = write!(out, "No {} available", kind);
            out
        };
    }
    match device {
        Some(device) => FixedStr::new(device.name.as_str()),
        None => {
            let mut out = FixedStr::empty();
            let _ = write!(out, "{} available", kind);
            out
        }
    }
}

pub(crate) fn network_status_text(net: &NetworkInfo) -> FixedStr<96> {
    let mut out = FixedStr::empty();
    if net.kind == NetworkKind::Unavailable {
        let _ = out.write_str(net.kind.label());
        return out;
    }
    if !net.interface.is_empty() {
        let _ = write!(out, "{} · {}", net.kind.label(), net.interface.as_str());
    } else {
        let _ = out.write_str(net.kind.label());
    }
    if !net.detail.is_empty() {
        let _ = write!(out, " · {}", net.detail.as_str());
    }
    out
}

/// Compute one System Properties row without allocating.
pub fn property_row(ui: &Ui, index: usize) -> InfoRow {
    let sys = &ui.system;
    let mut value = FixedStr::<96>::empty();
    match index {
        0 => InfoRow::heading("SYSTEM"),
        1 => {
            let _ = write!(value, "{} {}", sys.os_name, sys.os_version);
            InfoRow::pair("OS", value.as_str())
        }
        2 => {
            let _ = write!(value, "{} · {}", sys.kernel, sys.arch);
            InfoRow::pair("Kernel", value.as_str())
        }
        3 => {
            let _ = write!(value, "{} × {}", ui.screen.w, ui.screen.h);
            InfoRow::pair("Display", value.as_str())
        }
        4 => InfoRow::heading("PROCESSOR"),
        5 => {
            if sys.cpu.known {
                if !sys.cpu.vendor.is_empty() {
                    let _ = write!(value, "{} · ", sys.cpu.vendor);
                }
                let _ = value.write_str(sys.cpu.model.as_str());
            } else {
                let _ = value.write_str("CPU data unavailable");
            }
            InfoRow::pair("CPU", value.as_str())
        }
        6 => {
            let usage = format_cpu_usage(ui);
            if sys.cpu.known && sys.cpu.logical_cores > 0 {
                let _ = write!(value, "{} logical · {}", sys.cpu.logical_cores, usage);
            } else {
                let _ = write!(value, "{}", usage);
            }
            InfoRow::pair("Cores / Usage", value.as_str())
        }
        7 => InfoRow::heading("MEMORY"),
        8 => {
            if sys.memory.valid && sys.memory.total_bytes > 0 {
                let used = format_bytes(sys.memory.used_bytes());
                let total = format_bytes(sys.memory.total_bytes);
                let _ = write!(value, "{} / {}", used, total);
            } else {
                let _ = value.write_str("Memory data unavailable");
            }
            InfoRow::pair("Physical used", value.as_str())
        }
        9 => {
            if sys.memory.valid && sys.memory.total_bytes > 0 {
                let free = format_bytes(sys.memory.free_bytes);
                let _ = write!(value, "{} free · {}%", free, sys.memory.used_percent().unwrap_or(0));
            } else {
                let _ = value.write_str("Unavailable");
            }
            InfoRow::pair("Physical free", value.as_str())
        }
        10 => {
            if sys.memory.valid && sys.memory.heap_total_bytes > 0 {
                let used = format_bytes(sys.memory.heap_used_bytes);
                let total = format_bytes(sys.memory.heap_total_bytes);
                let _ = write!(
                    value,
                    "{} / {} · {}%",
                    used,
                    total,
                    sys.memory.heap_percent().unwrap_or(0)
                );
            } else {
                let _ = value.write_str("Unavailable");
            }
            InfoRow::pair("Kernel heap", value.as_str())
        }
        11 => InfoRow::heading("NETWORK"),
        12 => InfoRow::pair("Connection", network_status_text(&sys.network).as_str()),
        13 => {
            if sys.network.has_mac {
                let mac = format_mac(sys.network.mac);
                let _ = write!(value, "{} · {}", mac, sys.network.lease);
            } else if !sys.network.lease.is_empty() {
                let _ = value.write_str(sys.network.lease.as_str());
            } else {
                let _ = value.write_str("No link information");
            }
            InfoRow::pair("MAC / lease", value.as_str())
        }
        14 => {
            if sys.network.ipv4.is_some() || sys.network.netmask.is_some() {
                let ip = format_ip(sys.network.ipv4);
                let mask = format_ip(sys.network.netmask);
                let _ = write!(value, "{} / {}", ip, mask);
            } else {
                let _ = value.write_str("No IPv4 address");
            }
            InfoRow::pair("IPv4 / netmask", value.as_str())
        }
        15 => InfoRow::pair("Gateway", format_ip(sys.network.gateway).as_str()),
        16 => {
            let a = format_ip(sys.network.dns[0]);
            let b = format_ip(sys.network.dns[1]);
            let _ = write!(value, "{} · {}", a, b);
            InfoRow::pair("DNS", value.as_str())
        }
        17 => InfoRow::heading("AUDIO & CAPTURE"),
        18 => {
            if !sys.audio.initialized {
                let _ = value.write_str("Audio service not connected");
            } else if sys.audio.controller.is_empty() {
                let _ = value.write_str(if sys.audio.available {
                    "Controller present"
                } else {
                    "No audio controller"
                });
            } else {
                let _ = value.write_str(sys.audio.controller.as_str());
            }
            InfoRow::pair("Audio", value.as_str())
        }
        19 => {
            if sys.audio.initialized && sys.audio.available && sys.audio.output_count > 0 {
                let out = selected_audio_text(&sys.audio);
                let volume = format_volume(sys.audio.volume, sys.audio.muted);
                let _ = write!(value, "{} · {}", out, volume);
            } else {
                let _ = value.write_str("No available audio output");
            }
            InfoRow::pair("Output / volume", value.as_str())
        }
        20 => {
            if sys.capture.initialized {
                let mic = selected_capture_text(
                    true,
                    sys.capture.microphone_available,
                    sys.capture.selected_microphone(),
                    "microphone",
                );
                let cam = selected_capture_text(
                    true,
                    sys.capture.camera_available,
                    sys.capture.selected_camera(),
                    "camera",
                );
                let _ = write!(value, "Mic: {} · Camera: {}", mic, cam);
                if sys.capture.microphone_active || sys.capture.camera_active {
                    let _ = write!(
                        value,
                        " · {}",
                        match (sys.capture.microphone_active, sys.capture.camera_active) {
                            (true, true) => "recording + preview",
                            (true, false) => "recording",
                            (false, true) => "preview",
                            (false, false) => "",
                        }
                    );
                }
                if !sys.capture.detail.is_empty() {
                    let _ = write!(value, " · {}", sys.capture.detail);
                }
            } else {
                let _ = value.write_str("Capture service not connected");
            }
            InfoRow::pair("Capture", value.as_str())
        }
        21 => {
            let mut text = selected_capture_text(
                sys.capture.initialized,
                sys.capture.microphone_available,
                sys.capture.selected_microphone(),
                "microphone",
            );
            if sys.capture.microphone_active {
                let _ = write!(text, " · recording");
            }
            InfoRow::pair("Microphone", text.as_str())
        }
        22 => {
            let mut text = selected_capture_text(
                sys.capture.initialized,
                sys.capture.camera_available,
                sys.capture.selected_camera(),
                "camera",
            );
            if sys.capture.camera_active {
                let _ = write!(text, " · previewing");
            }
            InfoRow::pair("Camera", text.as_str())
        }
        23 => InfoRow::heading("DEVICE REGISTRY"),
        24 => {
            if sys.devices.initialized {
                let _ = write!(value, "{} device(s) reported", sys.devices.count);
            } else {
                let _ = value.write_str("Registry not connected");
            }
            InfoRow::pair("Devices", value.as_str())
        }
        _ => InfoRow::pair("", ""),
    }
}

fn cycle_index(current: Option<u8>, count: u8, dir: i8) -> Option<u8> {
    if count == 0 {
        return None;
    }
    let count = count as i32;
    let cur = current
        .filter(|&value| (value as usize) < count as usize)
        .map(i32::from);
    let next = if dir >= 0 {
        cur.map_or(0, |value| (value + 1) % count)
    } else {
        cur.map_or(0, |value| (value + count - 1) % count)
    };
    Some(next as u8)
}

impl Ui {
    fn damage_system_windows(&mut self) {
        for kind in [WindowKind::Settings, WindowKind::Devices, WindowKind::Properties] {
            if let Some(window) = self.wm.find_kind(kind) {
                if !window.minimized {
                    self.damage(window.client_rect());
                }
            }
        }
    }

    pub fn set_cpu(&mut self, cpu: CpuInfo) -> bool {
        if self.system.cpu == cpu {
            return false;
        }
        self.system.cpu = cpu;
        self.damage_system_windows();
        true
    }

    pub fn set_memory(&mut self, memory: MemoryInfo) -> bool {
        if self.system.memory == memory {
            return false;
        }
        self.system.memory = memory;
        self.damage_system_windows();
        true
    }

    pub fn set_os(&mut self, name: &str, version: &str, kernel: &str) -> bool {
        let name = FixedStr::new(name);
        let version = FixedStr::new(version);
        let kernel = FixedStr::new(kernel);
        if self.system.os_name == name
            && self.system.os_version == version
            && self.system.kernel == kernel
        {
            return false;
        }
        self.system.os_name = name;
        self.system.os_version = version;
        self.system.kernel = kernel;
        self.damage_system_windows();
        true
    }

    pub fn set_network(&mut self, network: NetworkInfo) -> bool {
        if self.system.network == network {
            return false;
        }
        self.system.network = network;
        self.damage_system_windows();
        self.damage(layout::panel_title_rect(self.work));
        if self.tray_popover {
            self.damage(layout::tray_popover_rect(self.work));
        }
        true
    }

    pub fn set_audio(&mut self, audio: AudioInfo) -> bool {
        if self.system.audio == audio {
            return false;
        }
        self.system.audio = audio;
        self.settings_ensure_focus_valid();
        self.damage_system_windows();
        self.damage(layout::panel_title_rect(self.work));
        if self.tray_popover {
            self.damage(layout::tray_popover_rect(self.work));
        }
        true
    }

    pub fn set_capture(&mut self, capture: CaptureInfo) -> bool {
        if self.system.capture == capture {
            return false;
        }
        self.system.capture = capture;
        self.settings_ensure_focus_valid();
        self.damage_system_windows();
        if self.tray_popover {
            self.damage(layout::tray_popover_rect(self.work));
        }
        true
    }

    pub fn set_devices(&mut self, devices: DeviceRegistry) -> bool {
        if self.system.devices == devices {
            return false;
        }
        self.system.devices = devices;
        let count = self.system.devices.count as usize;
        if count == 0 {
            self.system.devices_selected = 0;
            self.system.devices_scroll = 0;
        } else if self.system.devices_selected >= count {
            self.system.devices_selected = count - 1;
        }
        self.damage_system_windows();
        true
    }

    pub fn take_system_action(&mut self) -> Option<SystemAction> {
        self.system.take_action()
    }

    pub fn system_actions_pending(&self) -> usize {
        self.system.action_len
    }

    /// Load persisted settings from `.rustos-settings` in the mounted home
    /// tree. Safe to call explicitly after mount; also called lazily.
    pub fn load_settings(&mut self) -> bool {
        self.system.settings_loaded = true;
        self.system.prefs = SettingsPrefs::new();
        self.system.settings_file = None;
        let Some(id) = self.desk.home.lookup(crate::workspace::ROOT, SETTINGS_FILE) else {
            self.system.settings_status = FixedStr::new("Defaults");
            // With no saved preference, show the mode actually visible in
            // the framebuffer instead of a hard-coded list entry.
            if let Some(current) = DISPLAY_RESOLUTIONS.iter().position(|&(w, h)| {
                w as usize == self.screen.w && h as usize == self.screen.h
            }) {
                self.system.prefs.resolution = current as u8;
            }
            return false;
        };
        let parsed = self
            .desk
            .home
            .file(id)
            .and_then(SettingsPrefs::decode);
        let Some(prefs) = parsed else {
            self.system.settings_status = FixedStr::new("Settings file not recognized");
            return false;
        };
        self.system.prefs = prefs;
        self.system.settings_file = Some(id);
        self.system.settings_status = FixedStr::new("Loaded");
        self.apply_loaded_preferences();
        self.damage_system_windows();
        self.damage(self.screen_rect());
        true
    }

    pub(crate) fn ensure_settings_loaded(&mut self) {
        if !self.system.settings_loaded {
            self.load_settings();
        }
    }

    /// The kernel display backend rejected a requested mode. Restore the
    /// persisted resolution preference to the mode that is actually visible
    /// when it maps to an offered entry, rewrite an existing settings file,
    /// and report the rejection in Settings.
    pub fn display_resolution_failed(&mut self, width: u16, height: u16) {
        let requested = DISPLAY_RESOLUTIONS
            .iter()
            .position(|&(w, h)| w == width && h == height);
        let current = DISPLAY_RESOLUTIONS
            .iter()
            .position(|&(w, h)| w as usize == self.screen.w && h as usize == self.screen.h);
        if requested == Some(self.system.prefs.resolution as usize) {
            if let Some(current) = current {
                self.system.prefs.resolution = current as u8;
            }
        }
        if self.system.settings_file.is_some() {
            let _ = self.save_settings();
        }
        self.system.settings_status = FixedStr::new("Resolution unavailable");
        self.damage_system_windows();
    }

    fn apply_loaded_preferences(&mut self) {
        let prefs = self.system.prefs;
        self.system.push_action(SystemAction::SetVolume(prefs.volume));
        self.system.push_action(SystemAction::SetMuted(prefs.muted));
        self.system
            .push_action(SystemAction::SelectAudioOutput(prefs.audio_output));
        self.system
            .push_action(SystemAction::SelectMicrophone(prefs.microphone));
        self.system
            .push_action(SystemAction::SelectCamera(prefs.camera));
        let (width, height) = DISPLAY_RESOLUTIONS[prefs.resolution.min(2) as usize];
        self.system.push_action(SystemAction::SetResolution(width, height));
        self.system.push_action(SystemAction::SetTheme(prefs.theme));
        self.system
            .push_action(SystemAction::SetWallpaper(prefs.wallpaper));

        if self.system.audio.available && self.system.audio.output_count > 0 {
            self.system.audio.volume = prefs.volume.min(100);
            self.system.audio.muted = prefs.muted;
            self.system.audio.selected = prefs
                .audio_output
                .filter(|&index| (index as usize) < self.system.audio.output_count as usize);
        }
        if self.system.capture.initialized {
            self.system.capture.selected_microphone = prefs
                .microphone
                .filter(|&index| (index as usize) < self.system.capture.microphone_count as usize);
            self.system.capture.selected_camera = prefs
                .camera
                .filter(|&index| (index as usize) < self.system.capture.camera_count as usize);
        }
    }

    fn save_settings(&mut self) -> bool {
        self.ensure_settings_loaded();
        let record = self.system.prefs.encode();
        let root = crate::workspace::ROOT;
        let existing = self.desk.home.lookup(root, SETTINGS_FILE);
        let id = match existing {
            Some(id) if self.system.settings_file == Some(id) => {
                if self.desk.home.write(id, record.as_str().as_bytes()).is_err() {
                    self.system.settings_status = FixedStr::new("Storage error — not saved");
                    self.damage_system_windows();
                    return false;
                }
                id
            }
            Some(_) => {
                self.system.settings_status = FixedStr::new("Settings file not recognized");
                self.damage_system_windows();
                return false;
            }
            None => match self
                .desk
                .home
                .create(root, SETTINGS_FILE, record.as_str().as_bytes())
            {
                Ok(id) => id,
                Err(_) => {
                    self.system.settings_status = FixedStr::new("Storage full — not saved");
                    self.damage_system_windows();
                    return false;
                }
            },
        };
        self.system.settings_file = Some(id);
        self.system.settings_status = if self.desk.persistent {
            FixedStr::new("Saved")
        } else {
            FixedStr::new("Saved for this session")
        };
        self.desk.dirty = true;
        self.desk.save_after = 0;
        self.damage_system_windows();
        true
    }

    pub(crate) fn settings_cycle_output(&mut self, dir: i8) -> bool {
        self.ensure_settings_loaded();
        let audio = self.system.audio;
        if !audio.available || audio.output_count == 0 {
            return false;
        }
        let next = match cycle_index(audio.selected, audio.output_count, dir) {
            Some(index) => index,
            None => return false,
        };
        self.system.audio.selected = Some(next);
        self.system.prefs.audio_output = Some(next);
        self.system
            .push_action(SystemAction::SelectAudioOutput(Some(next)));
        let _ = self.save_settings();
        true
    }

    pub(crate) fn settings_adjust_volume(&mut self, delta: i16) -> bool {
        self.ensure_settings_loaded();
        let audio = self.system.audio;
        if !audio.available || audio.output_count == 0 {
            return false;
        }
        let next = (i16::from(audio.volume.min(100)) + delta).clamp(0, 100) as u8;
        if next == audio.volume {
            return false;
        }
        self.system.audio.volume = next;
        self.system.prefs.volume = next;
        self.system.push_action(SystemAction::SetVolume(next));
        let _ = self.save_settings();
        true
    }

    pub(crate) fn settings_toggle_mute(&mut self) -> bool {
        self.ensure_settings_loaded();
        let audio = self.system.audio;
        if !audio.available || audio.output_count == 0 {
            return false;
        }
        let muted = !audio.muted;
        self.system.audio.muted = muted;
        self.system.prefs.muted = muted;
        self.system.push_action(SystemAction::SetMuted(muted));
        let _ = self.save_settings();
        true
    }

    pub(crate) fn settings_cycle_microphone(&mut self, dir: i8) -> bool {
        self.ensure_settings_loaded();
        let capture = self.system.capture;
        if !capture.initialized || !capture.microphone_available || capture.microphone_count == 0 {
            return false;
        }
        let next = match cycle_index(
            capture.selected_microphone,
            capture.microphone_count,
            dir,
        ) {
            Some(index) => index,
            None => return false,
        };
        self.system.capture.selected_microphone = Some(next);
        self.system.prefs.microphone = Some(next);
        self.system
            .push_action(SystemAction::SelectMicrophone(Some(next)));
        let _ = self.save_settings();
        true
    }

    pub(crate) fn settings_cycle_camera(&mut self, dir: i8) -> bool {
        self.ensure_settings_loaded();
        let capture = self.system.capture;
        if !capture.initialized || !capture.camera_available || capture.camera_count == 0 {
            return false;
        }
        let next = match cycle_index(capture.selected_camera, capture.camera_count, dir) {
            Some(index) => index,
            None => return false,
        };
        self.system.capture.selected_camera = Some(next);
        self.system.prefs.camera = Some(next);
        self.system
            .push_action(SystemAction::SelectCamera(Some(next)));
        let _ = self.save_settings();
        true
    }

    pub(crate) fn settings_toggle_microphone(&mut self) -> bool {
        let capture = self.system.capture;
        if !capture.initialized || !capture.microphone_available {
            return false;
        }
        let enabled = !capture.microphone_active;
        self.system.capture.microphone_active = enabled;
        self.system
            .push_action(SystemAction::SetMicrophoneEnabled(enabled));
        self.damage_system_windows();
        true
    }

    pub(crate) fn settings_toggle_camera(&mut self) -> bool {
        let capture = self.system.capture;
        if !capture.initialized || !capture.camera_available {
            return false;
        }
        let enabled = !capture.camera_active;
        self.system.capture.camera_active = enabled;
        self.system
            .push_action(SystemAction::SetCameraEnabled(enabled));
        self.damage_system_windows();
        true
    }

    pub(crate) fn settings_cycle_resolution(&mut self, dir: i8) -> bool {
        self.ensure_settings_loaded();
        let current = self.system.prefs.resolution.min(2);
        let next = if dir < 0 {
            (current + DISPLAY_RESOLUTIONS.len() as u8 - 1) % DISPLAY_RESOLUTIONS.len() as u8
        } else {
            (current + 1) % DISPLAY_RESOLUTIONS.len() as u8
        };
        self.system.prefs.resolution = next;
        let (width, height) = DISPLAY_RESOLUTIONS[next as usize];
        self.system.push_action(SystemAction::SetResolution(width, height));
        let _ = self.save_settings();
        self.damage_system_windows();
        true
    }

    pub(crate) fn settings_cycle_theme(&mut self, dir: i8) -> bool {
        self.ensure_settings_loaded();
        let next = if dir < 0 {
            match self.system.prefs.theme {
                ThemeMode::Dark => ThemeMode::HighContrast,
                ThemeMode::Light => ThemeMode::Dark,
                ThemeMode::HighContrast => ThemeMode::Light,
            }
        } else {
            match self.system.prefs.theme {
                ThemeMode::Dark => ThemeMode::Light,
                ThemeMode::Light => ThemeMode::HighContrast,
                ThemeMode::HighContrast => ThemeMode::Dark,
            }
        };
        self.system.prefs.theme = next;
        self.system.push_action(SystemAction::SetTheme(next));
        let _ = self.save_settings();
        self.damage(self.screen_rect());
        self.damage_system_windows();
        true
    }

    pub(crate) fn settings_cycle_wallpaper(&mut self, _dir: i8) -> bool {
        self.ensure_settings_loaded();
        let next = match self.system.prefs.wallpaper {
            WallpaperChoice::Tide => WallpaperChoice::Dusk,
            WallpaperChoice::Dusk => WallpaperChoice::Tide,
        };
        self.system.prefs.wallpaper = next;
        self.system.push_action(SystemAction::SetWallpaper(next));
        let _ = self.save_settings();
        self.damage(self.screen_rect());
        self.damage_system_windows();
        true
    }

    fn settings_control_enabled(&self, row: usize) -> bool {
        match row {
            6..=8 => self.system.audio.available && self.system.audio.output_count > 0,
            10 => {
                self.system.capture.initialized
                    && self.system.capture.microphone_available
                    && self.system.capture.microphone_count > 0
            }
            11 => self.system.capture.initialized && self.system.capture.microphone_available,
            12 => {
                self.system.capture.initialized
                    && self.system.capture.camera_available
                    && self.system.capture.camera_count > 0
            }
            13 => self.system.capture.initialized && self.system.capture.camera_available,
            16..=18 => true,
            _ => false,
        }
    }

    fn next_settings_focus(&self, from: usize, dir: i8) -> usize {
        const INTERACTIVE: [usize; 10] = [6, 7, 8, 10, 11, 12, 13, 16, 17, 18];
        let len = INTERACTIVE.len();
        let start = INTERACTIVE.iter().position(|&row| row == from).unwrap_or(0);
        for step in 1..=len {
            let index = if dir >= 0 {
                (start + step) % len
            } else {
                (start + len - step % len) % len
            };
            let row = INTERACTIVE[index];
            if self.settings_control_enabled(row) {
                return row;
            }
        }
        from
    }

    fn settings_ensure_focus_valid(&mut self) {
        if self.settings_control_enabled(self.system.settings_focus) {
            return;
        }
        self.system.settings_focus = self.next_settings_focus(self.system.settings_focus, 1);
    }

    pub(crate) fn system_control(&mut self, control: SystemControl) -> bool {
        match control {
            SystemControl::SettingsOutputPrev => self.settings_cycle_output(-1),
            SystemControl::SettingsOutputNext => self.settings_cycle_output(1),
            SystemControl::SettingsVolumeDown => self.settings_adjust_volume(-5),
            SystemControl::SettingsVolumeUp => self.settings_adjust_volume(5),
            SystemControl::SettingsMute => self.settings_toggle_mute(),
            SystemControl::SettingsMicPrev => self.settings_cycle_microphone(-1),
            SystemControl::SettingsMicNext => self.settings_cycle_microphone(1),
            SystemControl::SettingsMicToggle => self.settings_toggle_microphone(),
            SystemControl::SettingsCameraPrev => self.settings_cycle_camera(-1),
            SystemControl::SettingsCameraNext => self.settings_cycle_camera(1),
            SystemControl::SettingsCameraToggle => self.settings_toggle_camera(),
            SystemControl::SettingsResolutionPrev => self.settings_cycle_resolution(-1),
            SystemControl::SettingsResolutionNext => self.settings_cycle_resolution(1),
            SystemControl::SettingsThemePrev => self.settings_cycle_theme(-1),
            SystemControl::SettingsThemeNext => self.settings_cycle_theme(1),
            SystemControl::SettingsWallpaperPrev | SystemControl::SettingsWallpaperNext => {
                self.settings_cycle_wallpaper(1)
            }
            SystemControl::DeviceRow(index) => {
                let count = self.system.devices.count as usize;
                if index < count {
                    self.system.devices_selected = index;
                    self.damage_system_windows();
                    true
                } else {
                    false
                }
            }
            SystemControl::OpenSettings => {
                self.open_window(WindowKind::Settings);
                true
            }
            SystemControl::OpenDevices => {
                self.open_window(WindowKind::Devices);
                true
            }
            SystemControl::OpenProperties => {
                self.open_window(WindowKind::Properties);
                true
            }
            SystemControl::OpenAbout => {
                self.open_window(WindowKind::About);
                true
            }
        }
    }

    /// Route keys for the focused Settings/Devices/Properties window.
    /// Returns `Some(true)` when consumed and redraw is needed.
    pub(crate) fn system_key(
        &mut self,
        kind: WindowKind,
        key: Key,
        _shift: bool,
        _ctrl: bool,
    ) -> Option<bool> {
        let client = self
            .wm
            .find_kind(kind)
            .filter(|w| !w.minimized)
            .map(|w| w.client_rect())?;
        self.ensure_settings_loaded();
        match kind {
            WindowKind::Settings => self.settings_key(client, key),
            WindowKind::Devices => self.devices_key(client, key),
            WindowKind::Properties => self.properties_key(client, key),
            _ => None,
        }
    }

    fn settings_key(&mut self, client: Rect, key: Key) -> Option<bool> {
        if !matches!(
            key,
            Key::Up
                | Key::Down
                | Key::Left
                | Key::Right
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
                | Key::Enter
                | Key::Char(b' ')
        ) {
            return None;
        }
        let visible = settings_visible_rows(client).max(1);
        let mut changed = false;
        match key {
            Key::Up => {
                self.system.settings_focus = self.next_settings_focus(self.system.settings_focus, -1);
                changed = true;
            }
            Key::Down => {
                self.system.settings_focus = self.next_settings_focus(self.system.settings_focus, 1);
                changed = true;
            }
            Key::PageUp => {
                self.system.settings_scroll = self.system.settings_scroll.saturating_sub(visible);
                changed = true;
            }
            Key::PageDown => {
                let max = SETTINGS_ROWS.saturating_sub(visible);
                self.system.settings_scroll = (self.system.settings_scroll + visible).min(max);
                changed = true;
            }
            Key::Home => {
                self.system.settings_focus = self.next_settings_focus(6, 1);
                changed = true;
            }
            Key::End => {
                self.system.settings_focus = self.next_settings_focus(18, -1);
                changed = true;
            }
            Key::Left | Key::Right => {
                let dir = if key == Key::Left { -1 } else { 1 };
                let focus = self.system.settings_focus;
                changed = match focus {
                    6 => self.settings_cycle_output(dir),
                    7 => self.settings_adjust_volume(if dir < 0 { -5 } else { 5 }),
                    8 => self.settings_toggle_mute(),
                    10 => self.settings_cycle_microphone(dir),
                    11 => self.settings_toggle_microphone(),
                    12 => self.settings_cycle_camera(dir),
                    13 => self.settings_toggle_camera(),
                    16 => self.settings_cycle_resolution(dir),
                    17 => self.settings_cycle_theme(dir),
                    18 => self.settings_cycle_wallpaper(dir),
                    _ => false,
                };
            }
            Key::Enter | Key::Char(b' ') => {
                let focus = self.system.settings_focus;
                changed = match focus {
                    6 => self.settings_cycle_output(1),
                    7 => self.settings_toggle_mute(),
                    8 => self.settings_toggle_mute(),
                    10 => self.settings_cycle_microphone(1),
                    11 => self.settings_toggle_microphone(),
                    12 => self.settings_cycle_camera(1),
                    13 => self.settings_toggle_camera(),
                    16 => self.settings_cycle_resolution(1),
                    17 => self.settings_cycle_theme(1),
                    18 => self.settings_cycle_wallpaper(1),
                    _ => false,
                };
            }
            _ => {}
        }
        self.settings_ensure_focus_valid();
        let visible = settings_visible_rows(client).max(1);
        let focus = self.system.settings_focus;
        if focus >= self.system.settings_scroll + visible {
            self.system.settings_scroll = focus + 1 - visible;
        } else if focus < self.system.settings_scroll {
            self.system.settings_scroll = focus;
        }
        let max = SETTINGS_ROWS.saturating_sub(visible);
        self.system.settings_scroll = self.system.settings_scroll.min(max);
        if changed {
            self.damage(client);
        }
        Some(changed)
    }

    fn devices_visible_rows(client: Rect) -> usize {
        devices_content(client).h / DEVICE_ROW_H
    }

    fn devices_key(&mut self, client: Rect, key: Key) -> Option<bool> {
        if !matches!(
            key,
            Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown
        ) {
            return None;
        }
        let count = self.system.devices.count as usize;
        let visible = Self::devices_visible_rows(client).max(1);
        let mut changed = false;
        match key {
            Key::Up if count > 0 => {
                self.system.devices_selected = self.system.devices_selected.saturating_sub(1);
                changed = true;
            }
            Key::Down if count > 0 => {
                self.system.devices_selected =
                    (self.system.devices_selected + 1).min(count.saturating_sub(1));
                changed = true;
            }
            Key::Home if count > 0 => {
                self.system.devices_selected = 0;
                changed = true;
            }
            Key::End if count > 0 => {
                self.system.devices_selected = count.saturating_sub(1);
                changed = true;
            }
            Key::PageUp => {
                self.system.devices_scroll = self.system.devices_scroll.saturating_sub(visible);
                changed = true;
            }
            Key::PageDown => {
                let max = count.saturating_sub(visible);
                self.system.devices_scroll = (self.system.devices_scroll + visible).min(max);
                changed = true;
            }
            _ => {}
        }
        let max = count.saturating_sub(visible);
        self.system.devices_scroll = self.system.devices_scroll.min(max);
        if count > 0 {
            let selected = self.system.devices_selected.min(count - 1);
            self.system.devices_selected = selected;
            if selected >= self.system.devices_scroll + visible {
                self.system.devices_scroll = selected + 1 - visible;
            } else if selected < self.system.devices_scroll {
                self.system.devices_scroll = selected;
            }
        }
        if changed {
            self.damage(client);
        }
        Some(changed)
    }

    fn properties_visible_rows(client: Rect) -> usize {
        properties_content(client).h / PROPERTY_ROW_H
    }

    fn properties_key(&mut self, client: Rect, key: Key) -> Option<bool> {
        if !matches!(
            key,
            Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown
        ) {
            return None;
        }
        let visible = Self::properties_visible_rows(client).max(1);
        let max = PROPERTY_ROWS.saturating_sub(visible);
        let old = self.system.properties_scroll;
        match key {
            Key::Up => self.system.properties_scroll = self.system.properties_scroll.saturating_sub(1),
            Key::Down => self.system.properties_scroll = (self.system.properties_scroll + 1).min(max),
            Key::PageUp => self.system.properties_scroll = self.system.properties_scroll.saturating_sub(visible),
            Key::PageDown => self.system.properties_scroll = (self.system.properties_scroll + visible).min(max),
            Key::Home => self.system.properties_scroll = 0,
            Key::End => self.system.properties_scroll = max,
            _ => return Some(false),
        }
        self.system.properties_scroll = self.system.properties_scroll.min(max);
        let changed = self.system.properties_scroll != old;
        if changed {
            self.damage(client);
        }
        Some(changed)
    }

    pub(crate) fn system_wheel(&mut self, kind: WindowKind, client: Rect, wheel: i8) -> bool {
        if wheel == 0 {
            return false;
        }
        let delta: isize = if wheel < 0 { 1 } else { -1 };
        match kind {
            WindowKind::Settings => {
                let visible = settings_visible_rows(client).max(1);
                let max = SETTINGS_ROWS.saturating_sub(visible);
                let old = self.system.settings_scroll;
                let next = if delta > 0 {
                    (old + 1).min(max)
                } else {
                    old.saturating_sub(1)
                };
                self.system.settings_scroll = next;
                if next != old {
                    self.damage(client);
                    true
                } else {
                    false
                }
            }
            WindowKind::Devices => {
                let visible = Self::devices_visible_rows(client).max(1);
                let max = (self.system.devices.count as usize).saturating_sub(visible);
                let old = self.system.devices_scroll;
                let next = if delta > 0 {
                    (old + 1).min(max)
                } else {
                    old.saturating_sub(1)
                };
                self.system.devices_scroll = next;
                if next != old {
                    self.damage(client);
                    true
                } else {
                    false
                }
            }
            WindowKind::Properties => {
                let visible = Self::properties_visible_rows(client).max(1);
                let max = PROPERTY_ROWS.saturating_sub(visible);
                let old = self.system.properties_scroll;
                let next = if delta > 0 {
                    (old + 1).min(max)
                } else {
                    old.saturating_sub(1)
                };
                self.system.properties_scroll = next;
                if next != old {
                    self.damage(client);
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(crate) fn system_tick(&mut self) {
        self.ensure_settings_loaded();
        let cpu = self.desk.monitor.cpu_percent();
        if cpu != self.system.last_cpu_percent {
            self.system.last_cpu_percent = cpu;
            if let Some(window) = self.wm.find_kind(WindowKind::Properties) {
                if !window.minimized {
                    let client = window.client_rect();
                    self.damage(client);
                }
            }
        }
    }
}

pub fn settings_content(client: Rect) -> Rect {
    layout::window_content_rect(
        client,
        theme::spacing::WINDOW_HEADER_H,
        theme::spacing::WINDOW_BOTTOM_PAD,
    )
}

pub fn settings_visible_rows(client: Rect) -> usize {
    settings_content(client).h / SETTINGS_ROW_H
}

pub fn settings_row_rect(client: Rect, row: usize, scroll: usize) -> Rect {
    if row < scroll || row >= scroll + settings_visible_rows(client) {
        return Rect::default();
    }
    let content = settings_content(client);
    Rect::new(
        content.x,
        content.y + (row - scroll) * SETTINGS_ROW_H,
        content.w,
        SETTINGS_ROW_H,
    )
}

pub fn settings_row_at(client: Rect, scroll: usize, point: Point) -> Option<(usize, Rect)> {
    let content = settings_content(client);
    if !contains(content, point) {
        return None;
    }
    let offset = (point.y - content.y as i32) / SETTINGS_ROW_H as i32;
    if offset < 0 {
        return None;
    }
    let row = scroll + offset as usize;
    let rect = settings_row_rect(client, row, scroll);
    (row < SETTINGS_ROWS && !rect.is_empty()).then_some((row, rect))
}

pub fn settings_action_at(
    ui: &Ui,
    client: Rect,
    point: Point,
) -> Option<(SystemControl, Rect)> {
    let (row, rect) = settings_row_at(client, ui.system.settings_scroll, point)?;
    if !ui.settings_control_enabled(row) {
        return None;
    }
    let left = Rect::new(rect.right().saturating_sub(68), rect.y + 4, 30, rect.h - 8);
    let right = Rect::new(rect.right().saturating_sub(34), rect.y + 4, 30, rect.h - 8);
    let control = match row {
        6 if contains(left, point) => SystemControl::SettingsOutputPrev,
        6 if contains(right, point) => SystemControl::SettingsOutputNext,
        7 if contains(left, point) => SystemControl::SettingsVolumeDown,
        7 if contains(right, point) => SystemControl::SettingsVolumeUp,
        8 => SystemControl::SettingsMute,
        10 if contains(left, point) => SystemControl::SettingsMicPrev,
        10 if contains(right, point) => SystemControl::SettingsMicNext,
        11 => SystemControl::SettingsMicToggle,
        12 if contains(left, point) => SystemControl::SettingsCameraPrev,
        12 if contains(right, point) => SystemControl::SettingsCameraNext,
        13 => SystemControl::SettingsCameraToggle,
        16 if contains(left, point) => SystemControl::SettingsResolutionPrev,
        16 if contains(right, point) => SystemControl::SettingsResolutionNext,
        17 if contains(left, point) => SystemControl::SettingsThemePrev,
        17 if contains(right, point) => SystemControl::SettingsThemeNext,
        18 if contains(left, point) => SystemControl::SettingsWallpaperPrev,
        18 if contains(right, point) => SystemControl::SettingsWallpaperNext,
        _ => return None,
    };
    let hit = match control {
        SystemControl::SettingsMute
        | SystemControl::SettingsMicToggle
        | SystemControl::SettingsCameraToggle => {
            Rect::new(rect.right().saturating_sub(94), rect.y + 4, 90, rect.h - 8)
        }
        _ if contains(left, point) => left,
        _ => right,
    };
    Some((control, hit))
}

pub fn devices_content(client: Rect) -> Rect {
    layout::window_content_rect(
        client,
        theme::spacing::WINDOW_HEADER_H,
        theme::spacing::WINDOW_BOTTOM_PAD,
    )
}

pub fn device_row_rect(client: Rect, visible_row: usize) -> Rect {
    let content = devices_content(client);
    let rows = Ui::devices_visible_rows(client);
    if visible_row >= rows {
        return Rect::default();
    }
    Rect::new(
        content.x,
        content.y + visible_row * DEVICE_ROW_H,
        content.w,
        DEVICE_ROW_H,
    )
}

pub fn devices_hit(ui: &Ui, client: Rect, point: Point) -> Option<(SystemControl, Rect)> {
    let content = devices_content(client);
    if !contains(content, point) {
        return None;
    }
    let offset = (point.y - content.y as i32) / DEVICE_ROW_H as i32;
    if offset < 0 {
        return None;
    }
    let visible = offset as usize;
    let index = ui.system.devices_scroll + visible;
    let rect = device_row_rect(client, visible);
    if rect.is_empty() || index >= ui.system.devices.count as usize {
        return None;
    }
    Some((SystemControl::DeviceRow(index), rect))
}

pub fn properties_content(client: Rect) -> Rect {
    layout::window_content_rect(
        client,
        theme::spacing::WINDOW_HEADER_H,
        theme::spacing::WINDOW_FOOTER_H,
    )
}

pub fn property_row_rect(client: Rect, visible_row: usize) -> Rect {
    let content = properties_content(client);
    let rows = Ui::properties_visible_rows(client);
    if visible_row >= rows {
        return Rect::default();
    }
    Rect::new(
        content.x,
        content.y + visible_row * PROPERTY_ROW_H,
        content.w,
        PROPERTY_ROW_H,
    )
}

pub fn properties_footer(client: Rect) -> [Rect; 3] {
    let y = client.bottom().saturating_sub(theme::spacing::WINDOW_HEADER_H);
    let pad = theme::spacing::WINDOW_PAD_X;
    let gap = theme::spacing::CONTROL_GAP;
    let usable = client.w.saturating_sub(pad * 2 + gap * 2);
    let w = usable / 3;
    [
        Rect::new(client.x + pad, y, w, 30),
        Rect::new(client.x + pad + w + gap, y, w, 30),
        Rect::new(client.x + pad + (w + gap) * 2, y, w, 30),
    ]
}

pub fn properties_hit(_ui: &Ui, client: Rect, point: Point) -> Option<(SystemControl, Rect)> {
    for (rect, control) in [
        (properties_footer(client)[0], SystemControl::OpenSettings),
        (properties_footer(client)[1], SystemControl::OpenDevices),
        (properties_footer(client)[2], SystemControl::OpenAbout),
    ] {
        if !rect.is_empty() && contains(rect, point) {
            return Some((control, rect));
        }
    }
    if !contains(properties_content(client), point) {
        return None;
    }
    None
}

/// Draw a soft section heading line used by system windows.
pub fn paint_system_header(
    p: &mut Painter,
    face: &rustos_type::Face,
    x: i32,
    y: i32,
    title: &str,
    subtitle: &str,
) {
    let pal = p.palette();
    p.text(face, x, y, title, pal.text, 255);
    p.text(&rustos_type::SANS_12, x, y + 21, subtitle, pal.dim_text, 255);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Point;
    use crate::input::{Buttons, Key, MousePacket};
    use crate::layout;
    use crate::paint::paint_scene;
    use crate::wm::WindowKind;
    use rustos_console::gop::PixelLayout;
    use rustos_console::surface::Surface;

    fn empty_ui(w: usize, h: usize) -> Ui {
        let mut ui = Ui::new(w, h);
        for kind in WindowKind::ALL {
            if let Some(window) = ui.wm.find_kind(kind) {
                ui.wm.close(window.id);
            }
        }
        ui
    }

    fn move_to(ui: &mut Ui, point: Point, buttons: Buttons) {
        ui.handle_mouse(MousePacket {
            dx: point.x - ui.cursor.x,
            dy: point.y - ui.cursor.y,
            buttons,
            wheel: 0,
            overflow: false,
        });
    }

    fn click(ui: &mut Ui, rect: Rect) -> crate::ui::Effect {
        let point = Point::new((rect.x + rect.w / 2) as i32, (rect.y + rect.h / 2) as i32);
        let left = Buttons {
            left: true,
            ..Buttons::default()
        };
        move_to(ui, point, left);
        ui.handle_mouse(MousePacket::default())
    }

    fn wheel(ui: &mut Ui, rect: Rect, delta: i8) {
        let point = Point::new((rect.x + rect.w / 2) as i32, (rect.y + rect.h / 2) as i32);
        move_to(ui, point, Buttons::default());
        ui.handle_mouse(MousePacket {
            wheel: delta,
            ..MousePacket::default()
        });
    }

    fn sample_network(kind: NetworkKind) -> NetworkInfo {
        let mut info = NetworkInfo::new();
        info.kind = kind;
        info.interface = FixedStr::new("eth0");
        info.mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
        info.has_mac = true;
        info.ipv4 = Some(Ipv4([10, 0, 2, 15]));
        info.netmask = Some(Ipv4([255, 255, 255, 0]));
        info.gateway = Some(Ipv4([10, 0, 2, 2]));
        info.dns = [Some(Ipv4([10, 0, 2, 3])), Some(Ipv4([1, 1, 1, 1]))];
        info.lease = FixedStr::new("DHCP bound");
        info.detail = FixedStr::new("e1000 NAT");
        info
    }

    fn sample_audio() -> AudioInfo {
        let mut audio = AudioInfo::new();
        audio.initialized = true;
        audio.available = true;
        audio.controller = FixedStr::new("Intel HDA 8086:2668");
        audio.push_output("Speaker (HDA)", "Analog");
        audio.push_output("HDMI 0", "HDMI");
        audio.selected = Some(0);
        audio.volume = 65;
        audio.muted = false;
        audio.state = FixedStr::new("Idle");
        audio
    }

    fn sample_capture() -> CaptureInfo {
        let mut capture = CaptureInfo::new();
        capture.initialized = true;
        capture.microphone_available = true;
        capture.camera_available = true;
        capture.push_microphone("HDA Input", "Available");
        capture.push_microphone("USB Microphone", "Ready");
        capture.push_camera("USB UVC Camera", "Idle");
        capture.push_camera("Virtual UVC Camera", "Idle");
        capture.selected_microphone = Some(0);
        capture.selected_camera = Some(0);
        capture.detail = FixedStr::new("Capture disabled by default");
        capture
    }

    fn sample_devices(count: usize) -> DeviceRegistry {
        let mut registry = DeviceRegistry::new();
        registry.initialized = true;
        for index in 0..count.min(MAX_DEVICES) {
            let mut name = FixedStr::<40>::new("Device ");
            let _ = write!(name, "{}", index);
            let mut bus = FixedStr::<14>::new("PCI 00:");
            let _ = write!(bus, "{:02x}.0", index);
            let mut entry = DeviceEntry::new(
                name.as_str(),
                bus.as_str(),
                if index % 2 == 0 {
                    DeviceClass::Storage
                } else {
                    DeviceClass::Network
                },
            );
            entry.driver = FixedStr::new(if index % 3 == 0 {
                "ahci"
            } else {
                "e1000"
            });
            entry.state = FixedStr::new("Started");
            entry.vendor_id = 0x8086;
            entry.device_id = 0x100e + index as u16;
            entry.has_ids = true;
            registry.push(entry);
        }
        registry
    }

    fn populate(ui: &mut Ui) {
        let mut cpu = CpuInfo::new();
        cpu.known = true;
        cpu.vendor = FixedStr::new("GenuineIntel");
        cpu.model = FixedStr::new("Intel Core Processor (Skylake)");
        cpu.logical_cores = 4;
        ui.set_cpu(cpu);
        ui.set_memory(MemoryInfo {
            valid: true,
            total_bytes: 512 * 1024 * 1024,
            free_bytes: 320 * 1024 * 1024,
            heap_used_bytes: 2 * 1024 * 1024,
            heap_total_bytes: 8 * 1024 * 1024,
        });
        ui.set_os("RustOS", "0.4.0", "kernel-v3");
        ui.set_network(sample_network(NetworkKind::Ethernet));
        ui.set_audio(sample_audio());
        ui.set_capture(sample_capture());
        ui.set_devices(sample_devices(12));
        ui.desk.monitor.sample(1_000, 200, 50, 100, 25, 100, 10);
        ui.desk.monitor.sample(2_000, 350, 50, 100, 25, 100, 20);
    }

    fn surface(memory: &mut [u8], w: usize, h: usize) -> Surface<'_> {
        // SAFETY: callers allocate exactly w*h*4 bytes.
        unsafe { Surface::new(memory, w, h, w * 4, PixelLayout::Bgrx32) }
    }

    #[test]
    fn start_launcher_apps_categories_and_search_work_at_800x600_and_1080p() {
        for (w, h) in [(800usize, 600usize), (1920, 1080)] {
            let mut ui = empty_ui(w, h);
            ui.handle_key(Key::Start, false, false);
            assert!(ui.menu.open);
            let count = ui.menu.len();
            let menu = layout::menu_rect(ui.work, count);
            assert_eq!(menu, ui.work);
            for (index, kind) in layout::LAUNCHER_APPS.iter().enumerate() {
                let rect = layout::launcher_app_rect(ui.work, index);
                assert!(!rect.is_empty(), "{w}x{h} app {index} empty");
                assert_eq!(rect.intersect(&menu), rect);
                for other in 0..layout::LAUNCHER_APPS.len() {
                    if other != index {
                        assert!(!rect.intersects(&layout::launcher_app_rect(ui.work, other)));
                    }
                }
                if !ui.menu.open {
                    ui.handle_key(Key::Start, false, false);
                }
                let effect = click(&mut ui, rect);
                assert!(
                    matches!(effect, crate::ui::Effect::WindowOpened(_)),
                    "{w}x{h} app {kind:?} effect {effect:?}"
                );
                assert_eq!(ui.wm.focused_window().unwrap().kind, *kind);
                assert!(!ui.menu.open);
                assert_eq!(
                    ui.handle_key(Key::Char(0x17), false, true),
                    crate::ui::Effect::WindowClosed(*kind)
                );
            }
            assert_eq!(ui.wm.len(), 0);

            // Favorites open the same real window types.
            for (index, kind) in layout::FAVORITES.iter().enumerate() {
                ui.handle_key(Key::Start, false, false);
                assert!(ui.menu.open);
                let rect = layout::launcher_favorites_rect(ui.work, index);
                assert!(!rect.is_empty());
                let effect = click(&mut ui, rect);
                assert!(matches!(effect, crate::ui::Effect::WindowOpened(_)));
                assert_eq!(ui.wm.focused_window().unwrap().kind, *kind);
                assert!(!ui.menu.open);
                ui.handle_key(Key::Char(0x17), false, true);
                assert_eq!(ui.wm.len(), 0);
            }

            // Categories filter only real applications and clear search so
            // the grid is visible again.
            ui.handle_key(Key::Start, false, false);
            let files_category = layout::launcher_category_rect(ui.work, 1);
            let _ = click(&mut ui, files_category);
            let apps = ui.menu.visible_apps();
            assert_eq!(apps.len, 2);
            assert_eq!(apps.get(0), Some(WindowKind::Files));
            assert_eq!(apps.get(1), Some(WindowKind::Exchange));
            ui.handle_key(Key::Escape, false, false);

            // Typing an app name into Start finds and opens it without any
            // pinned-tile hit.
            for (query, kind) in [
                ("files", WindowKind::Files),
                ("terminal", WindowKind::Terminal),
                ("browser", WindowKind::Browser),
                ("exchange", WindowKind::Exchange),
                ("settings", WindowKind::Settings),
                ("devices", WindowKind::Devices),
                ("system properties", WindowKind::Properties),
                ("tasks", WindowKind::Tasks),
            ] {
                ui.handle_key(Key::Start, false, false);
                for byte in query.bytes() {
                    ui.handle_key(Key::Char(byte), false, false);
                }
                let effect = ui.handle_key(Key::Enter, false, false);
                assert!(
                    matches!(effect, crate::ui::Effect::WindowOpened(_)),
                    "{w}x{h} query {query} effect {effect:?}"
                );
                assert_eq!(ui.wm.focused_window().unwrap().kind, kind);
                assert!(!ui.menu.open);
                ui.handle_key(Key::Char(0x17), false, true);
                assert_eq!(ui.wm.len(), 0);
            }
        }
    }

    #[test]
    fn taskbar_toggle_and_drag_route_new_windows() {
        let mut ui = empty_ui(800, 600);
        assert!(matches!(
            ui.open_window(WindowKind::Settings),
            crate::ui::Effect::WindowOpened(WindowKind::Settings)
        ));
        assert!(ui.wm.find_kind(WindowKind::Settings).is_some());
        let task = layout::task_button_rect(ui.work, 0, ui.wm.len());
        assert!(!task.is_empty());
        assert_eq!(
            click(&mut ui, task),
            crate::ui::Effect::WindowMinimized(WindowKind::Settings)
        );
        assert!(ui.wm.find_kind(WindowKind::Settings).unwrap().minimized);
        let task = layout::task_button_rect(ui.work, 0, ui.wm.len());
        assert_eq!(
            click(&mut ui, task),
            crate::ui::Effect::WindowFocused(WindowKind::Settings)
        );
        assert!(!ui.wm.find_kind(WindowKind::Settings).unwrap().minimized);
        let window = *ui.wm.find_kind(WindowKind::Settings).unwrap();
        let title = window.title_rect();
        let start = Point::new(title.x as i32 + 30, title.y as i32 + 8);
        let left = Buttons {
            left: true,
            ..Buttons::default()
        };
        move_to(&mut ui, start, left);
        move_to(&mut ui, Point::new(start.x + 24, start.y + 12), left);
        ui.handle_mouse(MousePacket::default());
        let moved = ui.wm.find_kind(WindowKind::Settings).unwrap();
        assert_eq!(moved.rect.x, window.rect.x + 24);
        assert_eq!(moved.rect.y, window.rect.y + 12);
    }

    #[test]
    fn system_windows_render_full_frame_and_clipped_at_both_resolutions() {
        for (w, h) in [(800usize, 600usize), (1920, 1080)] {
            for kind in [
                WindowKind::Settings,
                WindowKind::Devices,
                WindowKind::Properties,
            ] {
                let mut ui = empty_ui(w, h);
                populate(&mut ui);
                ui.open_window(kind);
                let window = *ui.wm.find_kind(kind).unwrap();
                assert!(window.rect.w >= kind.min_size().0);
                assert!(window.rect.h >= kind.min_size().1);
                assert!(window.rect.right() <= ui.work.right());
                assert!(window.rect.bottom() <= ui.work.bottom());

                // A full scene paint must succeed and draw non-blank content.
                let mut memory = std::vec![0u8; w * h * 4];
                {
                    let mut s = surface(&mut memory, w, h);
                    paint_scene(&mut s, Rect::new(0, 0, w, h), &ui);
                }
                let client = window.client_rect();
                let mut lit = 0usize;
                for y in client.y..client.bottom() {
                    for x in client.x..client.right() {
                        let word = u32::from_le_bytes(
                            memory[(y * w + x) * 4..(y * w + x + 1) * 4]
                                .try_into()
                                .unwrap(),
                        );
                        if word != 0 {
                            lit += 1;
                        }
                    }
                }
                assert!(lit > 10_000, "{w}x{h} {kind:?} only {lit} client pixels");

                // Painting through the window client dirty clip touches no
                // pixel outside that clip.
                let mut clipped = std::vec![0u8; w * h * 4];
                {
                    let mut s = surface(&mut clipped, w, h);
                    paint_scene(&mut s, client, &ui);
                }
                let mut inside = 0usize;
                for y in 0..h {
                    for x in 0..w {
                        let offset = (y * w + x) * 4;
                        let word = u32::from_le_bytes(clipped[offset..offset + 4].try_into().unwrap());
                        if x >= client.x && x < client.right() && y >= client.y && y < client.bottom() {
                            inside += usize::from(word != 0);
                        } else {
                            assert_eq!(
                                word, 0,
                                "{w}x{h} {kind:?} drew outside its dirty clip at {x},{y}"
                            );
                        }
                    }
                }
                assert!(inside > 10_000, "{w}x{h} {kind:?} clipped paint empty");
            }
        }
    }

    #[test]
    fn real_data_property_rows_and_honest_unavailable_defaults() {
        let mut ui = empty_ui(800, 600);
        // Before any host snapshot arrives nothing is invented.
        assert!(property_row(&ui, 5).value.as_str().contains("unavailable"));
        assert!(property_row(&ui, 8).value.as_str().contains("unavailable"));
        assert!(property_row(&ui, 12).value.as_str().contains("unavailable"));
        assert!(property_row(&ui, 18).value.as_str().contains("not connected"));
        assert!(property_row(&ui, 20).value.as_str().contains("not connected"));
        assert!(property_row(&ui, 24).value.as_str().contains("not connected"));
        assert_eq!(property_row(&ui, 3).value.as_str(), "800 × 600");

        populate(&mut ui);
        assert!(property_row(&ui, 1).value.as_str().contains("RustOS 0.4.0"));
        assert!(property_row(&ui, 2).value.as_str().contains("kernel-v3"));
        assert!(property_row(&ui, 5).value.as_str().contains("Intel Core Processor"));
        assert!(property_row(&ui, 6).value.as_str().contains("4 logical"));
        assert!(property_row(&ui, 6).value.as_str().contains("65% busy"));
        assert!(property_row(&ui, 8).value.as_str().contains("MiB /"));
        assert!(property_row(&ui, 9).value.as_str().contains("37%"));
        assert!(property_row(&ui, 12).value.as_str().contains("Ethernet"));
        assert!(property_row(&ui, 14).value.as_str().contains("10.0.2.15 / 255.255.255.0"));
        assert!(property_row(&ui, 15).value.as_str().contains("10.0.2.2"));
        assert!(property_row(&ui, 16).value.as_str().contains("10.0.2.3 · 1.1.1.1"));
        assert!(property_row(&ui, 18).value.as_str().contains("Intel HDA"));
        assert!(property_row(&ui, 19).value.as_str().contains("Speaker (HDA)"));
        assert!(property_row(&ui, 19).value.as_str().contains("65%"));
        assert!(property_row(&ui, 21).value.as_str().contains("HDA Input"));
        assert!(property_row(&ui, 22).value.as_str().contains("USB UVC Camera"));
        assert!(property_row(&ui, 24).value.as_str().contains("12 device"));

        let mut wifi = sample_network(NetworkKind::EthernetViaWifiHost);
        wifi.interface = FixedStr::new("eth1");
        assert!(ui.set_network(wifi));
        assert!(property_row(&ui, 12)
            .value
            .as_str()
            .contains("Ethernet via host Wi-Fi"));
        assert!(!ui.set_network(wifi));
    }

    #[test]
    fn settings_controls_disable_unavailable_and_apply_real_actions() {
        let mut ui = empty_ui(800, 600);
        ui.desk.persistent = true;
        ui.open_window(WindowKind::Settings);
        let client = ui.wm.find_kind(WindowKind::Settings).unwrap().client_rect();
        // No audio device: real volume/mute/output controls are absent.
        let row7 = settings_row_rect(client, 7, 0);
        let plus = Rect::new(row7.right().saturating_sub(34), row7.y + 4, 30, row7.h - 8);
        let point = Point::new((plus.x + plus.w / 2) as i32, (plus.y + plus.h / 2) as i32);
        assert_eq!(settings_action_at(&ui, client, point), None);
        let _ = click(&mut ui, plus);
        assert_eq!(ui.system.audio.volume, 0);
        assert_eq!(ui.system_actions_pending(), 0);
        assert!(ui.desk.home.lookup(crate::workspace::ROOT, SETTINGS_FILE).is_none());

        populate(&mut ui);
        assert_eq!(ui.system.audio.volume, 65);
        assert_eq!(ui.system.audio.selected, Some(0));
        assert!(settings_action_at(&ui, client, point).is_some());
        let _ = click(&mut ui, plus);
        assert_eq!(ui.system.audio.volume, 70);
        assert_eq!(ui.system.prefs.volume, 70);
        assert_eq!(ui.take_system_action(), Some(SystemAction::SetVolume(70)));
        assert_eq!(ui.system.settings_status.as_str(), "Saved");
        assert!(ui.desk.dirty);
        let id = ui
            .desk
            .home
            .lookup(crate::workspace::ROOT, SETTINGS_FILE)
            .unwrap();
        assert!(ui.desk.home.file(id).unwrap().starts_with(b"rustos-settings-v1\n"));
        // Hidden settings file is not a Desktop item and not listed by Files.
        ui.refresh_folder();
        assert!(!ui
            .files
            .all_entries()
            .any(|entry| entry.name() == SETTINGS_FILE));
        assert!(!ui
            .menu
            .search_results(&ui.files)
            .items
            .iter()
            .flatten()
            .any(|_| false));

        // Output selector.
        let row6 = settings_row_rect(client, 6, 0);
        let next = Rect::new(row6.right().saturating_sub(34), row6.y + 4, 30, row6.h - 8);
        let _ = click(&mut ui, next);
        assert_eq!(ui.system.audio.selected, Some(1));
        assert_eq!(ui.system.prefs.audio_output, Some(1));
        assert_eq!(
            ui.take_system_action(),
            Some(SystemAction::SelectAudioOutput(Some(1)))
        );
        // Mute toggle.
        let row8 = settings_row_rect(client, 8, 0);
        let mute = Rect::new(row8.right().saturating_sub(90), row8.y + 4, 86, row8.h - 8);
        let _ = click(&mut ui, mute);
        assert!(ui.system.audio.muted);
        assert!(ui.system.prefs.muted);
        assert_eq!(ui.take_system_action(), Some(SystemAction::SetMuted(true)));
        // Microphone selector + recording toggle.
        let mic_row = settings_row_rect(client, 10, 0);
        let mic_next = Rect::new(
            mic_row.right().saturating_sub(34),
            mic_row.y + 4,
            30,
            mic_row.h - 8,
        );
        let _ = click(&mut ui, mic_next);
        assert_eq!(ui.system.capture.selected_microphone, Some(1));
        assert_eq!(
            ui.take_system_action(),
            Some(SystemAction::SelectMicrophone(Some(1)))
        );
        let mic_toggle = settings_row_rect(client, 11, 0);
        let _ = click(&mut ui, mic_toggle);
        assert!(ui.system.capture.microphone_active);
        assert_eq!(
            ui.take_system_action(),
            Some(SystemAction::SetMicrophoneEnabled(true))
        );
        // Camera selector + preview toggle; scroll the short 800x600 client.
        ui.system.settings_scroll = 2;
        let cam_row = settings_row_rect(client, 12, 2);
        let cam_next = Rect::new(
            cam_row.right().saturating_sub(34),
            cam_row.y + 4,
            30,
            cam_row.h - 8,
        );
        let _ = click(&mut ui, cam_next);
        assert_eq!(ui.system.capture.selected_camera, Some(1));
        assert_eq!(
            ui.take_system_action(),
            Some(SystemAction::SelectCamera(Some(1)))
        );
        let cam_toggle = settings_row_rect(client, 13, 2);
        let _ = click(&mut ui, cam_toggle);
        assert!(ui.system.capture.camera_active);
        assert_eq!(
            ui.take_system_action(),
            Some(SystemAction::SetCameraEnabled(true))
        );
        assert_eq!(ui.system.prefs.volume, 70);
        assert_eq!(ui.system.prefs.audio_output, Some(1));
        assert!(ui.system.prefs.muted);
        assert_eq!(ui.system.prefs.microphone, Some(1));
        assert_eq!(ui.system.prefs.camera, Some(1));
        assert_eq!(ui.system_actions_pending(), 0);

        // Keyboard on the focused Settings window: Down moves focus to
        // volume, Right raises volume, Enter on mute toggles it.
        ui.system.settings_focus = 6;
        let _ = ui.handle_key(Key::Down, false, false);
        assert_eq!(ui.system.settings_focus, 7);
        let before = ui.system.audio.volume;
        let _ = ui.handle_key(Key::Right, false, false);
        assert_eq!(ui.system.audio.volume, before + 5);
        assert_eq!(ui.take_system_action(), Some(SystemAction::SetVolume(before + 5)));
        let _ = ui.handle_key(Key::Down, false, false);
        assert_eq!(ui.system.settings_focus, 8);
        let was_muted = ui.system.audio.muted;
        let _ = ui.handle_key(Key::Enter, false, false);
        assert_eq!(ui.system.audio.muted, !was_muted);
        assert_eq!(ui.take_system_action(), Some(SystemAction::SetMuted(!was_muted)));
    }

    #[test]
    fn settings_persist_through_home_image_and_restore_actions() {
        let mut ui = empty_ui(800, 600);
        ui.desk.persistent = true;
        populate(&mut ui);
        // Set concrete non-default preferences through the real controls.
        assert!(ui.settings_adjust_volume(7)); // 72
        assert!(ui.settings_toggle_mute());
        assert!(ui.settings_cycle_output(1)); // index 1
        assert!(ui.settings_cycle_microphone(1)); // index 1
        assert!(ui.settings_cycle_camera(1)); // index 1
        assert!(ui.settings_cycle_resolution(1)); // 1600x900
        assert!(ui.settings_cycle_theme(1)); // Light
        assert!(ui.settings_cycle_wallpaper(1)); // fast default Dusk -> Tide
        while ui.take_system_action().is_some() {}
        let expected = ui.system.prefs;
        assert_eq!(expected.volume, 72);
        assert!(expected.muted);
        assert_eq!(expected.audio_output, Some(1));
        assert_eq!(expected.microphone, Some(1));
        assert_eq!(expected.camera, Some(1));
        assert_eq!(expected.resolution, 1);
        assert_eq!(expected.theme, ThemeMode::Light);
        assert_eq!(expected.wallpaper, WallpaperChoice::Tide);
        let mut image = [0u8; crate::workspace::IMAGE_SIZE];
        ui.desk.home.encode(&mut image).unwrap();

        let mut ui2 = empty_ui(800, 600);
        ui2.desk.persistent = true;
        ui2.desk.home.decode(&image).unwrap();
        ui2.set_audio(sample_audio());
        ui2.set_capture(sample_capture());
        assert!(ui2.load_settings());
        assert_eq!(ui2.system.prefs, expected);
        assert_eq!(ui2.system.audio.volume, 72);
        assert!(ui2.system.audio.muted);
        assert_eq!(ui2.system.audio.selected, Some(1));
        assert_eq!(ui2.system.capture.selected_microphone, Some(1));
        assert_eq!(ui2.system.capture.selected_camera, Some(1));
        assert_eq!(ui2.system.settings_status.as_str(), "Loaded");
        assert_eq!(ui2.take_system_action(), Some(SystemAction::SetVolume(72)));
        assert_eq!(ui2.take_system_action(), Some(SystemAction::SetMuted(true)));
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SelectAudioOutput(Some(1)))
        );
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SelectMicrophone(Some(1)))
        );
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SelectCamera(Some(1)))
        );
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SetResolution(1600, 900))
        );
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SetTheme(ThemeMode::Light))
        );
        assert_eq!(
            ui2.take_system_action(),
            Some(SystemAction::SetWallpaper(WallpaperChoice::Tide))
        );
        assert_eq!(ui2.take_system_action(), None);
    }

    #[test]
    fn rejected_resolution_restores_visible_preference_and_settings_file() {
        let mut ui = empty_ui(1280, 800);
        ui.desk.persistent = true;
        populate(&mut ui);
        assert!(ui.settings_cycle_resolution(1)); // request 1600x900
        assert_eq!(ui.system.prefs.resolution, 1);
        while ui.take_system_action().is_some() {}

        // Backend refused (e.g. VBE VRAM too small or non-Bochs display).
        ui.display_resolution_failed(1600, 900);
        assert_eq!(ui.screen.w, 1280);
        assert_eq!(ui.screen.h, 800);
        assert_eq!(ui.system.prefs.resolution, 0);
        assert_eq!(ui.system.settings_status.as_str(), "Resolution unavailable");

        let mut image = [0u8; crate::workspace::IMAGE_SIZE];
        ui.desk.home.encode(&mut image).unwrap();
        let mut ui2 = empty_ui(1280, 800);
        ui2.desk.persistent = true;
        ui2.desk.home.decode(&image).unwrap();
        ui2.set_audio(sample_audio());
        ui2.set_capture(sample_capture());
        assert!(ui2.load_settings());
        assert_eq!(ui2.system.prefs.resolution, 0);
        let mut saw_corrected = false;
        let mut saw_rejected = false;
        while let Some(action) = ui2.take_system_action() {
            match action {
                SystemAction::SetResolution(1280, 800) => saw_corrected = true,
                SystemAction::SetResolution(1600, 900) => saw_rejected = true,
                _ => {}
            }
        }
        assert!(saw_corrected);
        assert!(!saw_rejected);
    }

    #[test]
    fn display_workspace_controls_emit_actions_even_without_audio() {
        let mut ui = empty_ui(800, 600);
        ui.open_window(WindowKind::Settings);
        let client = ui.wm.find_kind(WindowKind::Settings).unwrap().client_rect();
        // Display/workspace controls are always offered; the backend decides
        // which requested resolution it can apply.
        ui.system.settings_scroll = 8;
        for (row, expected) in [
            (16u16, SystemAction::SetResolution(1600, 900)),
            (17, SystemAction::SetTheme(ThemeMode::Light)),
            (18, SystemAction::SetWallpaper(WallpaperChoice::Tide)),
        ] {
            let r = settings_row_rect(client, row as usize, 8);
            assert!(!r.is_empty(), "row {row} must be visible after scroll");
            let right = Rect::new(r.right().saturating_sub(34), r.y + 4, 30, r.h - 8);
            let point = Point::new((right.x + right.w / 2) as i32, (right.y + right.h / 2) as i32);
            assert!(settings_action_at(&ui, client, point).is_some());
            let _ = click(&mut ui, right);
            assert_eq!(ui.take_system_action(), Some(expected));
        }
        assert_eq!(ui.system.prefs.resolution, 1);
        assert_eq!(ui.system.prefs.theme, ThemeMode::Light);
        assert_eq!(ui.system.prefs.wallpaper, WallpaperChoice::Tide);
        assert_eq!(ui.system.settings_status.as_str(), "Saved for this session");
    }

    #[test]
    fn unrecognized_settings_file_is_never_overwritten() {
        let mut ui = empty_ui(800, 600);
        let id = ui
            .desk
            .home
            .create(crate::workspace::ROOT, SETTINGS_FILE, b"user-notes")
            .unwrap();
        assert!(!ui.load_settings());
        assert_eq!(ui.system.settings_status.as_str(), "Settings file not recognized");
        ui.set_audio(sample_audio());
        assert!(ui.settings_adjust_volume(5));
        assert_eq!(
            ui.system.settings_status.as_str(),
            "Settings file not recognized"
        );
        assert_eq!(ui.desk.home.file(id), Some(&b"user-notes"[..]));
        ui.refresh_folder();
        assert!(!ui.files.all_entries().any(|e| e.name() == SETTINGS_FILE));
    }

    #[test]
    fn device_registry_selection_scroll_and_property_navigation() {
        let mut ui = empty_ui(800, 600);
        populate(&mut ui);
        ui.open_window(WindowKind::Devices);
        let client = ui.wm.find_kind(WindowKind::Devices).unwrap().client_rect();
        let content = devices_content(client);
        let visible = (content.h / DEVICE_ROW_H).max(1);
        assert!(visible < 12);
        let row1 = device_row_rect(client, 1);
        let point = Point::new((row1.x + 20) as i32, (row1.y + 10) as i32);
        assert!(matches!(
            devices_hit(&ui, client, point),
            Some((SystemControl::DeviceRow(1), _))
        ));
        let _ = click(&mut ui, row1);
        assert_eq!(ui.system.devices_selected, 1);
        let _ = ui.handle_key(Key::Down, false, false);
        assert_eq!(ui.system.devices_selected, 2);
        wheel(&mut ui, content, -1);
        assert_eq!(ui.system.devices_scroll, 1);
        let second_point = Point::new((row1.x + 20) as i32, (row1.y + 10) as i32);
        assert!(matches!(
            devices_hit(&ui, client, second_point),
            Some((SystemControl::DeviceRow(2), _))
        ));
        let _ = ui.handle_key(Key::End, false, false);
        assert_eq!(ui.system.devices_selected, 11);
        assert!(ui.system.devices_scroll > 0);

        // Properties footer buttons are real navigation to other shell
        // windows.
        ui.wm.close(ui.wm.find_kind(WindowKind::Devices).unwrap().id);
        ui.open_window(WindowKind::Properties);
        let prop_client = ui
            .wm
            .find_kind(WindowKind::Properties)
            .unwrap()
            .client_rect();
        let footer = properties_footer(prop_client);
        let _ = click(&mut ui, footer[0]);
        assert!(ui.wm.find_kind(WindowKind::Settings).is_some());
        assert_eq!(
            ui.wm.focused_window().map(|w| w.kind),
            Some(WindowKind::Settings)
        );
        ui.wm.close(ui.wm.find_kind(WindowKind::Settings).unwrap().id);
        let _ = click(&mut ui, footer[1]);
        assert!(ui.wm.find_kind(WindowKind::Devices).is_some());
        ui.wm.close(ui.wm.find_kind(WindowKind::Devices).unwrap().id);
        let _ = click(&mut ui, footer[2]);
        assert!(ui.wm.find_kind(WindowKind::About).is_some());
    }

    #[test]
    fn browser_and_exchange_windows_route_input_and_paint() {
        let (w, h) = (800usize, 600usize);
        let mut ui = empty_ui(w, h);
        ui.open_window(WindowKind::Browser);
        let window = *ui.wm.find_kind(WindowKind::Browser).unwrap();
        let client = window.client_rect();
        let mut memory = std::vec![0u8; w * h * 4];
        {
            let mut s = surface(&mut memory, w, h);
            paint_scene(&mut s, Rect::new(0, 0, w, h), &ui);
        }
        let ink = (client.y..client.bottom())
            .flat_map(|y| (client.x..client.right()).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let offset = (y * w + x) * 4;
                u32::from_le_bytes(memory[offset..offset + 4].try_into().unwrap()) != 0
            })
            .count();
        assert!(ink > 10_000, "browser client only {ink} painted pixels");
        let center = Rect::new(client.x + 40, client.y + 20, 12, 12);
        let _ = click(&mut ui, center);
        for key in [Key::Tab, Key::Char(b'h'), Key::Char(b'i'), Key::Enter] {
            let _ = ui.handle_key(key, false, false);
        }
        let _ = ui.handle_mouse(MousePacket {
            wheel: -1,
            ..MousePacket::default()
        });
        assert_eq!(ui.wm.focused_window().unwrap().kind, WindowKind::Browser);
        ui.handle_key(Key::Char(0x17), false, true);
        assert!(ui.wm.find_kind(WindowKind::Browser).is_none());

        ui.open_window(WindowKind::Exchange);
        let window = *ui.wm.find_kind(WindowKind::Exchange).unwrap();
        let client = window.client_rect();
        let rows = crate::exchange::ExchangeUi::rows_for_client(client);
        assert!(rows >= 2);
        ui.exchange
            .set_location(crate::exchange::ExchangeRoot::Downloads, crate::exchange::DOWNLOADS, "Downloads");
        ui.exchange.set_status(true, true, 64 * 1024 * 1024, "Exchange ready");
        ui.exchange.clear_entries();
        assert!(ui.exchange.push_entry(10, 1, "import.txt", 123, false));
        assert!(ui.exchange.push_entry(11, 1, "report.txt", 456, false));
        ui.exchange.finish_entries(rows);
        let row1 = crate::exchange::ExchangeUi::row_rect(client, 1);
        let _ = click(&mut ui, row1);
        assert_eq!(ui.exchange.selected_index(), 1);
        ui.ticks = 20;
        let _ = click(&mut ui, row1);
        assert_eq!(
            ui.exchange.take_action(),
            Some(crate::exchange::ExchangeAction::Activate(11))
        );
        let shared = crate::exchange::ExchangeUi::sidebar_rect(
            client,
            crate::exchange::ExchangeRoot::Shared,
        );
        let _ = click(&mut ui, shared);
        assert_eq!(
            ui.exchange.take_action(),
            Some(crate::exchange::ExchangeAction::SwitchRoot(
                crate::exchange::ExchangeRoot::Shared
            ))
        );
        let mut memory = std::vec![0u8; w * h * 4];
        let mut s = surface(&mut memory, w, h);
        paint_scene(&mut s, Rect::new(0, 0, w, h), &ui);
        let changed = (0..w * h).filter(|&i| memory[i * 4] != 0).count();
        assert!(changed > 100_000, "exchange scene too blank: {changed}");
    }

    #[test]
    fn high_contrast_theme_cycles_bidirectionally_and_persists() {
        let mut ui = empty_ui(1280, 800);
        assert_eq!(ui.system.prefs.theme, ThemeMode::Dark);
        assert!(ui.settings_cycle_theme(1));
        assert_eq!(ui.system.prefs.theme, ThemeMode::Light);
        assert!(ui.settings_cycle_theme(1));
        assert_eq!(ui.system.prefs.theme, ThemeMode::HighContrast);
        assert_eq!(ui.system.prefs.theme.label(), "High Contrast");
        assert!(ui.system.prefs.theme.is_high_contrast());

        let encoded = ui.system.prefs.encode();
        let decoded = SettingsPrefs::decode(encoded.as_str().as_bytes()).expect("decode hc prefs");
        assert_eq!(decoded.theme, ThemeMode::HighContrast);

        assert!(ui.settings_cycle_theme(1));
        assert_eq!(ui.system.prefs.theme, ThemeMode::Dark);
        assert!(ui.settings_cycle_theme(-1));
        assert_eq!(ui.system.prefs.theme, ThemeMode::HighContrast);
        assert!(ui.settings_cycle_theme(-1));
        assert_eq!(ui.system.prefs.theme, ThemeMode::Light);
    }

    #[test]
    fn system_windows_share_identical_horizontal_padding() {
        let client = Rect::new(40, 60, 620, 460);
        let settings = settings_content(client);
        let devices = devices_content(client);
        let props = properties_content(client);
        let footer = properties_footer(client);
        let pad = theme::spacing::WINDOW_PAD_X;

        assert_eq!(settings.x - client.x, pad);
        assert_eq!(client.right() - settings.right(), pad);
        assert_eq!(devices.x - client.x, pad);
        assert_eq!(client.right() - devices.right(), pad);
        assert_eq!(props.x - client.x, pad);
        assert_eq!(client.right() - props.right(), pad);
        assert_eq!(footer[0].x - client.x, pad);
        assert_eq!(settings.y, devices.y);
        assert_eq!(devices.y, props.y);
    }
}
