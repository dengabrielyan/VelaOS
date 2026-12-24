// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! Microphone (PCM/WAV) and camera (UVC) capture adapter for kernel-v3.
//!
//! Privacy model: nothing is enabled at boot. The module reads an optional
//! QEMU `fw_cfg` file `opt/rustos/capture` (see `vm/capture.sh`); without it,
//! or when the string is malformed, every stream stays off. Enabling happens
//! only through the explicit public actions `set_microphone(true)` /
//! `set_camera_preview(true)`, driven by the GUI/system-properties toggles,
//! and `disable`/`release_all` stop the stream and release the link.
//!
//! Sources:
//! * `audio=virtual` / `video=virtual`: synthetic PCM sine and the recorded
//!   JPEG frames from `capture/testdata`, fed through the real
//!   `rustos-capture` sessions/UVC class driver. Verification level:
//!   `transport verified` for the virtual data path (never claimed as
//!   hardware).
//! * `audio=hda`: queries `crate::audio::capture_status()` for advertised
//!   ADC attachment points. `rustos-audio` currently exposes them read-only
//!   and never arms an input stream, so enabling is refused with
//!   `NotAvailable` and the status stays `hardware untested`.
//! * `video=uvc`: once the USB worker owns the probed `UsbService`, publishes
//!   its topology through [`bind_usb`], and xHCI enumerates a UVC device, the
//!   control/alternate-setting/streaming path is synchronized through
//!   `kernel-v3/src/usb_worker.rs`. The capture adapter never retains a raw
//!   pointer into the USB owner. Without a bound service or enumerated UVC
//!   device, enabling is refused with `NotAvailable`. Real UVC hardware
//!   remains `hardware untested` until exercised on a physical camera.
//!
//! `selftest=1` runs the deterministic virtual selftest (and a live-runtime
//! cycle) at init and prints `[capture] SELFTEST PASS|FAIL` /
//! `[capture] LIVE PASS|FAIL` markers. It uses no real camera or microphone.

use core::slice;

use rustos_capture::fwcfg;
use rustos_capture::pcm::AudioCaptureController;
use rustos_capture::status_lines as render_status_lines;
use rustos_capture::uvc::{VideoConfig, parse_descriptors};
#[cfg(feature = "gui")]
use rustos_capture::uvc::SetupPacket;
#[cfg(feature = "gui")]
use rustos_capture::{EndpointTransfer, UvcTransport};
use rustos_capture::{
    AudioCaptureInfo, AudioCaptureSession, AudioMode, CaptureArgs, CaptureError, CaptureStatus,
    FrameInfo, LinkState, MAX_ARGS_LEN, PcmFormat, SelftestBuffers, SelftestReport,
    SelectedFormat, SourceKind, StatusLines, UvcCamera, Verification, VideoCaptureController,
    VideoCaptureInfo, VideoMode, VideoPreviewSession, VirtualPcmController, VirtualUvcTransport,
    WAV_HEADER_LEN, WavSummary,
};
use rustos_cpu::asm::InterruptGuard;
use rustos_cpu::sync::SyncUnsafeCell;

const WAV_CAP: usize = 128 * 1024;
const FRAME_CAP: usize = 64 * 1024;
/// WAV buffer the live recording path reserves (also bounded by `wav_kb`).
const LIVE_WAV_MIN: usize = WAV_HEADER_LEN + 4096;
/// fw_cfg port pair (QEMU): selector 0x510, data 0x511.
const FW_CFG_SELECTOR_PORT: u16 = 0x510;
const FW_CFG_DATA_PORT: u16 = 0x511;
/// Virtual camera frame size (recorded 64x48 fixture).
const VIRTUAL_WIDTH: u16 = 64;
const VIRTUAL_HEIGHT: u16 = 48;

const UVC_DESCRIPTORS: &[u8] = include_bytes!("../../capture/testdata/uvc_descriptors.bin");
const FRAME_A: &[u8] = include_bytes!("../../capture/testdata/frame_64x48.jpg");
const FRAME_B: &[u8] = include_bytes!("../../capture/testdata/frame_64x48_b.jpg");
static VIRTUAL_FRAMES: [&[u8]; 2] = [FRAME_A, FRAME_B];

#[repr(C, align(16))]
struct WavBytes([u8; WAV_CAP]);
#[repr(C, align(16))]
struct FrameBytes([u8; FRAME_CAP]);

static WAV_BUF: SyncUnsafeCell<WavBytes> = SyncUnsafeCell::new(WavBytes([0; WAV_CAP]));
static FRAME_BUF: SyncUnsafeCell<FrameBytes> = SyncUnsafeCell::new(FrameBytes([0; FRAME_CAP]));

/// Runtime snapshot that outlives active sessions.
struct Runtime {
    args: CaptureArgs,
    initialized: bool,
    config_error: Option<&'static str>,
    audio_last: Option<WavSummary>,
    audio_error: Option<CaptureError>,
    video_last: Option<FrameInfo>,
    video_frames: u64,
    video_dropped: u64,
    video_bad: u64,
    video_error: Option<CaptureError>,
    usb_attached: bool,
    usb_slot: Option<u8>,
    usb_descriptor_bytes: usize,
    last_selftest: Option<SelftestReport>,
    last_live_ok: bool,
}

impl Runtime {
    const fn new() -> Self {
        Self {
            args: CaptureArgs::DEFAULT,
            initialized: false,
            config_error: None,
            audio_last: None,
            audio_error: None,
            video_last: None,
            video_frames: 0,
            video_dropped: 0,
            video_bad: 0,
            video_error: None,
            usb_attached: false,
            usb_slot: None,
            usb_descriptor_bytes: 0,
            last_selftest: None,
            last_live_ok: false,
        }
    }
}

static RUNTIME: SyncUnsafeCell<Runtime> = SyncUnsafeCell::new(Runtime::new());
static AUDIO: SyncUnsafeCell<Option<AudioCaptureSession<'static, AudioLink>>> =
    SyncUnsafeCell::new(None);
static VIDEO: SyncUnsafeCell<Option<VideoPreviewSession<VideoLink>>> =
    SyncUnsafeCell::new(None);

/// Audio link chosen by configuration. Virtual is the synthetic controller;
/// Hardware wraps the audio-driver attachment probe.
enum AudioLink {
    Virtual(VirtualPcmController),
    Hardware(HardwareAudioLink),
}

impl AudioCaptureController for AudioLink {
    fn info(&self) -> AudioCaptureInfo {
        match self {
            AudioLink::Virtual(inner) => inner.info(),
            AudioLink::Hardware(inner) => inner.info(),
        }
    }

    fn state(&self) -> LinkState {
        match self {
            AudioLink::Virtual(inner) => inner.state(),
            AudioLink::Hardware(inner) => inner.state(),
        }
    }

    fn start_capture(&mut self, format: PcmFormat) -> Result<(), CaptureError> {
        match self {
            AudioLink::Virtual(inner) => inner.start_capture(format),
            AudioLink::Hardware(inner) => inner.start_capture(format),
        }
    }

    fn read_pcm(&mut self, out: &mut [u8]) -> Result<usize, CaptureError> {
        match self {
            AudioLink::Virtual(inner) => inner.read_pcm(out),
            AudioLink::Hardware(inner) => inner.read_pcm(out),
        }
    }

    fn stop_capture(&mut self) -> Result<(), CaptureError> {
        match self {
            AudioLink::Virtual(inner) => inner.stop_capture(),
            AudioLink::Hardware(inner) => inner.stop_capture(),
        }
    }
}

/// HDA input attachment: `rustos-audio` publishes read-only ADC points and
/// arms no input stream, so the link reports the points and refuses to start.
#[derive(Clone, Copy)]
struct HardwareAudioLink {
    points: usize,
    started: bool,
}

impl HardwareAudioLink {
    fn from_driver() -> Self {
        let points = crate::audio::capture_status().count;
        Self {
            points,
            started: false,
        }
    }
}

impl AudioCaptureController for HardwareAudioLink {
    fn info(&self) -> AudioCaptureInfo {
        AudioCaptureInfo {
            source: SourceKind::Hardware,
            verification: Verification::HardwareUntested,
            format: PcmFormat::CD,
            max_block_bytes: 0,
            label: "Intel HDA input (audio exposes read-only ADC points)",
        }
    }

    fn state(&self) -> LinkState {
        if self.started {
            LinkState::Streaming
        } else if self.points > 0 {
            LinkState::Idle
        } else {
            LinkState::Detached
        }
    }

    fn start_capture(&mut self, format: PcmFormat) -> Result<(), CaptureError> {
        format.validate()?;
        // rustos-audio intentionally never arms an input stream in this wave.
        Err(CaptureError::NotAvailable)
    }

    fn read_pcm(&mut self, _out: &mut [u8]) -> Result<usize, CaptureError> {
        Err(CaptureError::NotActive)
    }

    fn stop_capture(&mut self) -> Result<(), CaptureError> {
        self.started = false;
        Ok(())
    }
}

/// Real UVC transport over the synchronized kernel USB worker
/// (`kernel-v3/src/usb_worker.rs`). The service is owned by the worker; this
/// transport stores only the slot id and never holds a raw `UsbService`
/// pointer, so an AP poll cannot race with a capture control transfer.
#[cfg(feature = "gui")]
struct RawUsbUvcTransport {
    slot: u8,
}

#[cfg(feature = "gui")]
impl RawUsbUvcTransport {
    fn new(slot: u8) -> Self {
        Self { slot }
    }
}

#[cfg(feature = "gui")]
impl Drop for RawUsbUvcTransport {
    fn drop(&mut self) {
        // A stopped or failed camera session must not leave prefetch active.
        crate::usb_worker::clear_uvc_stream();
    }
}

#[cfg(feature = "gui")]
fn map_usb_error(error: rustos_usb::UsbError) -> CaptureError {
    use rustos_usb::UsbError;
    match error {
        UsbError::Timeout => CaptureError::Transport,
        UsbError::NotConnected | UsbError::NoDevice | UsbError::NoSlot => CaptureError::NotAvailable,
        UsbError::NoEndpoint | UsbError::UnsupportedEndpoint => CaptureError::Unsupported,
        UsbError::Unsupported(_) | UsbError::UnsupportedClass => CaptureError::Unsupported,
        UsbError::InvalidDescriptor => CaptureError::InvalidDescriptor,
        UsbError::BufferTooLarge => CaptureError::BufferTooSmall,
        _ => CaptureError::Transport,
    }
}

#[cfg(feature = "gui")]
impl UvcTransport for RawUsbUvcTransport {
    fn control_in(&mut self, setup: SetupPacket, data: &mut [u8]) -> Result<usize, CaptureError> {
        let slot = self.slot;
        crate::usb_worker::uvc_control_in(
            slot,
            setup.request_type,
            setup.request,
            setup.value,
            setup.index,
            data,
        )
        .map_err(map_usb_error)
    }

    fn control_out(&mut self, setup: SetupPacket, data: &[u8]) -> Result<(), CaptureError> {
        let slot = self.slot;
        crate::usb_worker::uvc_control_out(
            slot,
            setup.request_type,
            setup.request,
            setup.value,
            setup.index,
            data,
        )
        .map(|_| ())
        .map_err(map_usb_error)
    }

    fn set_interface(&mut self, interface: u8, alt: u8) -> Result<(), CaptureError> {
        let slot = self.slot;
        crate::usb_worker::uvc_set_interface(slot, interface, alt)
            .map_err(map_usb_error)
    }

    fn read_payload(&mut self, out: &mut [u8]) -> Result<usize, CaptureError> {
        let slot = self.slot;
        crate::usb_worker::uvc_read_payload(slot, out).map_err(map_usb_error)
    }
}

/// Publish the USB service's current UVC topology into the capture runtime.
/// The service itself is owned by `usb_worker`; no pointer is retained here.
/// Safe to call again after hotplug or from `usb_worker::init`.
#[cfg(feature = "gui")]
pub fn bind_usb(usb: &mut crate::usb::UsbService) {
    let slot = usb.uvc_slot();
    let descriptor_bytes = slot
        .and_then(|slot| usb.uvc_config_descriptor(slot))
        .map(|bytes| bytes.len())
        .unwrap_or(0);
    let (changed, keep_ready) = {
        let _guard = InterruptGuard::new();
        // SAFETY: serialized by the guard on the BSP.
        let rt = unsafe { &mut *RUNTIME.get() };
        let changed = !rt.usb_attached
            || rt.usb_slot != slot
            || rt.usb_descriptor_bytes != descriptor_bytes;
        rt.usb_attached = true;
        rt.usb_slot = slot;
        rt.usb_descriptor_bytes = descriptor_bytes;
        let keep_ready = slot.is_some()
            || rt.args.audio == AudioMode::Virtual
            || rt.args.video == VideoMode::Virtual;
        (changed, keep_ready)
    };
    // Track hotplug both ways: a bound virtual source or an enumerated UVC
    // device keeps the capture owner ready; unplugging the last UVC device
    // drops readiness instead of leaving a stale owner bit.
    crate::drivers::set_owner_ready(crate::drivers::Owner::Capture, keep_ready);
    if changed {
        match slot {
            Some(slot) => kprintln!(
                "[capture] usb transport bound: uvc slot={} config_descriptor={} B (real hardware path untested; no UVC device claim until enabled)",
                slot, descriptor_bytes
            ),
            None => kprintln!(
                "[capture] usb transport bound: no UVC device enumerated (camera hardware unavailable)"
            ),
        }
    }
}

/// Drop the capture-side USB topology snapshot when the USB worker stops.
#[cfg(feature = "gui")]
pub fn unbind_usb() {
    let keep_ready = {
        let _guard = InterruptGuard::new();
        // SAFETY: serialized by the guard on the BSP.
        let rt = unsafe { &mut *RUNTIME.get() };
        rt.usb_attached = false;
        rt.usb_slot = None;
        rt.usb_descriptor_bytes = 0;
        rt.args.audio == AudioMode::Virtual || rt.args.video == VideoMode::Virtual
    };
    crate::drivers::set_owner_ready(crate::drivers::Owner::Capture, keep_ready);
}

#[cfg(feature = "gui")]
fn sync_usb_topology(rt: &mut Runtime) {
    if let Some(topology) = crate::usb_worker::topology() {
        rt.usb_attached = topology.attached;
        rt.usb_slot = topology.slot;
        rt.usb_descriptor_bytes = topology.descriptor_bytes;
    }
}

#[cfg(not(feature = "gui"))]
fn sync_usb_topology(_rt: &mut Runtime) {}

/// Camera link chosen by configuration.
enum VideoLink {
    Virtual(UvcCamera<'static, VirtualUvcTransport>),
    #[cfg(feature = "gui")]
    Usb(UvcCamera<'static, RawUsbUvcTransport>),
    Hardware(HardwareVideoLink),
}

impl VideoLink {
    /// (assembler-dropped frames, validation-rejected frames) for status.
    fn stats_for_status(&self) -> (u64, u64) {
        match self {
            VideoLink::Virtual(camera) => {
                let stats = camera.stats();
                (stats.assembler.frames_dropped, stats.bad_frames)
            }
            #[cfg(feature = "gui")]
            VideoLink::Usb(camera) => {
                let stats = camera.stats();
                (stats.assembler.frames_dropped, stats.bad_frames)
            }
            VideoLink::Hardware(_) => (0, 0),
        }
    }
}

impl VideoCaptureController for VideoLink {
    fn info(&self) -> VideoCaptureInfo {
        match self {
            VideoLink::Virtual(inner) => inner.info(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.info(),
            VideoLink::Hardware(inner) => inner.info(),
        }
    }

    fn state(&self) -> LinkState {
        match self {
            VideoLink::Virtual(inner) => inner.state(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.state(),
            VideoLink::Hardware(inner) => inner.state(),
        }
    }

    fn start_preview(&mut self, config: VideoConfig) -> Result<SelectedFormat, CaptureError> {
        match self {
            VideoLink::Virtual(inner) => inner.start_preview(config),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.start_preview(config),
            VideoLink::Hardware(inner) => inner.start_preview(config),
        }
    }

    fn stop_preview(&mut self) -> Result<(), CaptureError> {
        match self {
            VideoLink::Virtual(inner) => inner.stop_preview(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.stop_preview(),
            VideoLink::Hardware(inner) => inner.stop_preview(),
        }
    }

    fn poll_frame(&mut self) -> Result<Option<FrameInfo>, CaptureError> {
        match self {
            VideoLink::Virtual(inner) => inner.poll_frame(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.poll_frame(),
            VideoLink::Hardware(inner) => inner.poll_frame(),
        }
    }

    fn frame(&self) -> &[u8] {
        match self {
            VideoLink::Virtual(inner) => inner.frame(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.frame(),
            VideoLink::Hardware(inner) => inner.frame(),
        }
    }

    fn frame_info(&self) -> Option<FrameInfo> {
        match self {
            VideoLink::Virtual(inner) => inner.frame_info(),
            #[cfg(feature = "gui")]
            VideoLink::Usb(inner) => inner.frame_info(),
            VideoLink::Hardware(inner) => inner.frame_info(),
        }
    }
}

/// UVC hardware placeholder: the USB stack has no UVC transport adapter yet.
struct HardwareVideoLink;

impl VideoCaptureController for HardwareVideoLink {
    fn info(&self) -> VideoCaptureInfo {
        VideoCaptureInfo {
            source: SourceKind::Hardware,
            verification: Verification::HardwareUntested,
            label: "USB Video Class (usb transport not attached)",
            max_frame_bytes: 0,
        }
    }

    fn state(&self) -> LinkState {
        LinkState::Detached
    }

    fn start_preview(&mut self, _config: VideoConfig) -> Result<SelectedFormat, CaptureError> {
        Err(CaptureError::NotAvailable)
    }

    fn stop_preview(&mut self) -> Result<(), CaptureError> {
        Ok(())
    }

    fn poll_frame(&mut self) -> Result<Option<FrameInfo>, CaptureError> {
        Ok(None)
    }

    fn frame(&self) -> &[u8] {
        &[]
    }

    fn frame_info(&self) -> Option<FrameInfo> {
        None
    }
}

/// Availability snapshot for shell-ui system properties. Device selection
/// has no effect: there are no selectable hardware devices in this adapter.
/// Virtual sources exist only for explicit test configurations.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CaptureAvailability {
    /// `init()` has run.
    pub initialized: bool,
    /// Configured audio source.
    pub audio_mode: AudioMode,
    /// Configured video source.
    pub video_mode: VideoMode,
    /// Real stream-capable microphone devices (0: HDA input is not armed).
    pub microphone_device_count: usize,
    /// Real UVC camera devices enumerated (0: no UVC transport attached).
    pub camera_device_count: usize,
    /// Read-only ADC attachment points advertised by `rustos-audio`.
    pub hda_capture_points: usize,
    /// A `UsbService` owner has been registered with [`bind_usb`].
    pub usb_service_bound: bool,
    /// A microphone stream can actually be started with the current config.
    pub microphone_stream_available: bool,
    /// A camera preview can actually be started with the current config.
    pub camera_stream_available: bool,
    /// Whether a device-index selection could change anything (always false).
    pub selection_has_effect: bool,
    /// Source kind reported for the microphone.
    pub microphone_source: SourceKind,
    /// Source kind reported for the camera.
    pub camera_source: SourceKind,
    /// Honest verification level for the microphone path.
    pub microphone_verification: Verification,
    /// Honest verification level for the camera path.
    pub camera_verification: Verification,
}

fn fw_cfg_select(selector: u16) {
    // SAFETY: ring 0; ports 0x510/0x511 are QEMU fw_cfg. On machines without
    // fw_cfg the reads below fail the "QEMU" magic check harmlessly.
    unsafe { rustos_cpu::asm::outw(FW_CFG_SELECTOR_PORT, selector) };
}

fn fw_cfg_read_byte() -> u8 {
    // SAFETY: paired with fw_cfg_select, same port pair.
    unsafe { rustos_cpu::asm::inb(FW_CFG_DATA_PORT) }
}

fn fw_cfg_read(out: &mut [u8]) {
    for byte in out {
        *byte = fw_cfg_read_byte();
    }
}

fn be32(bytes: [u8; 4]) -> u32 {
    u32::from_be_bytes(bytes)
}

/// Read and parse `opt/rustos/capture` from QEMU fw_cfg. `Ok(default)` when
/// the file or fw_cfg itself is absent. Any malformed input is an error so
/// the caller can keep everything off.
fn read_configured_args() -> Result<CaptureArgs, &'static str> {
    fw_cfg_select(0x0000);
    let mut magic = [0u8; 4];
    fw_cfg_read(&mut magic);
    if &magic != b"QEMU" {
        return Ok(CaptureArgs::DEFAULT);
    }
    fw_cfg_select(fwcfg::FW_CFG_FILE_DIR);
    let mut count_bytes = [0u8; 4];
    fw_cfg_read(&mut count_bytes);
    let count = be32(count_bytes);
    if count == 0 {
        return Ok(CaptureArgs::DEFAULT);
    }
    if count as usize > 256 {
        return Err("implausible fw_cfg directory count");
    }
    // Stream the directory one 64-byte entry at a time: no large stack
    // buffer and no fixed limit on how many other fw_cfg files precede us.
    let mut found = None;
    for _ in 0..count {
        let mut raw = [0u8; fwcfg::FW_CFG_FILE_ENTRY_LEN];
        fw_cfg_read(&mut raw);
        let entry = fwcfg::FwCfgFile::from_entry(&raw).map_err(|_| "invalid fw_cfg directory")?;
        if entry.matches_name("opt/rustos/capture") {
            found = Some((entry.select, entry.size));
            break;
        }
    }
    let Some((selector, size)) = found else {
        return Ok(CaptureArgs::DEFAULT);
    };
    if size as usize > MAX_ARGS_LEN {
        return Err("capture configuration too long");
    }
    let mut bytes = [0u8; MAX_ARGS_LEN];
    let len = (size as usize).min(bytes.len());
    fw_cfg_select(selector);
    fw_cfg_read(&mut bytes[..len]);
    let text = core::str::from_utf8(&bytes[..len]).map_err(|_| "capture configuration is not UTF-8")?;
    CaptureArgs::parse(text).map_err(|error| error.as_str())
}

/// SAFETY: callers hold an `InterruptGuard` (single-core serialization) and
/// use each buffer for at most one session at a time.
unsafe fn wav_slice(len: usize) -> &'static mut [u8] {
    let len = len.min(WAV_CAP);
    // SAFETY: `WavBytes` is `#[repr(C, align(16))]` with a single `[u8; N]`
    // field at offset 0; the static lives for the whole kernel.
    unsafe { slice::from_raw_parts_mut(WAV_BUF.get().cast::<u8>(), len) }
}

/// SAFETY: same contract as [`wav_slice`].
unsafe fn frame_slice() -> &'static mut [u8] {
    // SAFETY: single `[u8; N]` field at offset 0; static storage.
    unsafe { slice::from_raw_parts_mut(FRAME_BUF.get().cast::<u8>(), FRAME_CAP) }
}

/// Read the capture configuration and print the boot summary. Never enables
/// a stream by itself; `selftest=1` explicitly runs the virtual test cycle.
pub fn init() {
    let (args, config_error) = match read_configured_args() {
        Ok(args) => (args, None),
        Err(error) => (CaptureArgs::DEFAULT, Some(error)),
    };
    {
        let _guard = InterruptGuard::new();
        // SAFETY: serialized by the interrupt guard on a single-core kernel.
        let rt = unsafe { &mut *RUNTIME.get() };
        rt.args = args;
        rt.initialized = true;
        rt.config_error = config_error;
        rt.audio_last = None;
        rt.audio_error = None;
        rt.video_last = None;
        rt.video_frames = 0;
        rt.video_dropped = 0;
        rt.video_bad = 0;
        rt.video_error = None;
        rt.last_selftest = None;
        rt.last_live_ok = false;
    }
    kprintln!(
        "[capture] init: audio={} video={} selftest={} (capture OFF until explicit enable; indicators OFF)",
        args.audio.as_str(),
        args.video.as_str(),
        if args.selftest { 1 } else { 0 }
    );
    if let Some(error) = config_error {
        kprintln!(
            "[capture] configuration rejected: {}; all capture stays disabled",
            error
        );
    }
    match args.audio {
        AudioMode::Off => kprintln!("[capture] microphone: no source configured (off)"),
        AudioMode::Virtual => kprintln!(
            "[capture] microphone: source=virtual synthetic PCM (transport verified); explicitly enable to record"
        ),
        AudioMode::Hda => kprintln!(
            "[capture] microphone: source=hda hardware untested (audio driver arms no input stream; enable will be refused)"
        ),
    }
    match args.video {
        VideoMode::Off => kprintln!("[capture] camera: no source configured (off)"),
        VideoMode::Virtual => kprintln!(
            "[capture] camera: source=virtual UVC over recorded frames (parser+transport verified); explicitly enable to preview"
        ),
        VideoMode::Uvc => kprintln!(
            "[capture] camera: source=uvc hardware untested (usb transport not attached; enable will be refused)"
        ),
    }
    if args.selftest {
        run_selftest(&args);
        let live_ok = run_live_cycle(&args);
        {
            let _guard = InterruptGuard::new();
            // SAFETY: serialized by the guard.
            let rt = unsafe { &mut *RUNTIME.get() };
            rt.last_live_ok = live_ok;
        }
        kprintln!(
            "[capture] LIVE {}",
            if live_ok { "PASS" } else { "FAIL" }
        );
    }
}

fn run_selftest(args: &CaptureArgs) {
    let requested = (args.wav_kb as usize) * 1024;
    let wav_cap = requested.clamp(WAV_HEADER_LEN + 4096, WAV_CAP);
    // SAFETY: `init` runs before any live session exists; the buffers are
    // borrowed only for the duration of this synchronous test.
    let wav = unsafe { wav_slice(wav_cap) };
    // SAFETY: same as above, distinct static buffer.
    let frame = unsafe { frame_slice() };
    let report = rustos_capture::run_virtual(
        args,
        SelftestBuffers { wav, frame },
        &mut |line| kprintln!("[capture] {}", line),
    );
    {
        let _guard = InterruptGuard::new();
        // SAFETY: serialized by the guard.
        let rt = unsafe { &mut *RUNTIME.get() };
        rt.last_selftest = Some(report);
    }
    kprintln!(
        "[capture] SELFTEST {} checks={} failures={} pcm_blocks={} wav={} B frames={} crc32={:#010x} video_frames={} last={} B crc32={:#010x} payloads={} errors={} starts/stops a={}/{} v={}/{}",
        if report.passed { "PASS" } else { "FAIL" },
        report.checks,
        report.failures,
        report.pcm_blocks,
        report.wav_bytes,
        report.wav_frames,
        report.wav_crc32,
        report.video_frames,
        report.video_bytes,
        report.video_crc32,
        report.payloads,
        report.payload_errors,
        report.audio_starts,
        report.audio_stops,
        report.video_starts,
        report.video_stops
    );
}

/// Exercise the live-runtime API (`set_microphone` / `set_camera_preview` /
/// `poll`) exactly as the GUI settings will call it, and leave it off.
fn run_live_cycle(args: &CaptureArgs) -> bool {
    let mut ok = true;
    // --- Microphone ---------------------------------------------------
    let audio_result = set_microphone(true);
    match args.audio {
        AudioMode::Virtual => {
            if audio_result.is_ok() {
                for _ in 0..32 {
                    poll();
                    let blocks = status().audio.bytes_recorded / (PcmFormat::CD.frame_bytes() as u64 * 480);
                    if blocks >= 3 {
                        break;
                    }
                }
                let stop = set_microphone(false);
                let st = status();
                let live_ok = stop.is_ok()
                    && !st.audio.active
                    && !st.microphone_indicator
                    && st.audio.frames_recorded >= 3 * 480
                    && st.audio.finalized_bytes > WAV_HEADER_LEN as u64
                    && st.audio.last_crc32 != 0;
                kprintln!(
                    "[capture] live audio: source=virtual active=0 frames={} wav={} B crc32={:#010x} result={}",
                    st.audio.frames_recorded,
                    st.audio.finalized_bytes,
                    st.audio.last_crc32,
                    if live_ok { "ok" } else { "FAIL" }
                );
                ok &= live_ok;
            } else {
                kprintln!("[capture] live audio: FAIL explicit virtual enable was refused");
                ok = false;
            }
        }
        AudioMode::Hda | AudioMode::Off => {
            // Both must refuse without arming anything and leave indicators off.
            let st = status();
            let refused_ok = audio_result == Err(CaptureError::NotAvailable)
                && !st.audio.active
                && !st.microphone_indicator;
            kprintln!(
                "[capture] live audio: source={} enable_refused={} indicator=0 result={}",
                args.audio.as_str(),
                if audio_result.is_err() { 1 } else { 0 },
                if refused_ok { "ok" } else { "FAIL" }
            );
            ok &= refused_ok;
        }
    }
    // --- Camera -------------------------------------------------------
    let video_result = set_camera_preview(true);
    match args.video {
        VideoMode::Virtual => {
            if video_result.is_ok() {
                for _ in 0..32 {
                    poll();
                    if status().video.frames >= 2 {
                        break;
                    }
                }
                let stop = set_camera_preview(false);
                let st = status();
                let live_ok = stop.is_ok()
                    && !st.video.active
                    && !st.camera_indicator
                    && st.video.frames >= 2
                    && st.video.width == VIRTUAL_WIDTH
                    && st.video.height == VIRTUAL_HEIGHT
                    && st.video.last_frame_bytes > 0;
                kprintln!(
                    "[capture] live camera: source=virtual active=0 frames={} last={}x{} {} B result={}",
                    st.video.frames,
                    st.video.width,
                    st.video.height,
                    st.video.last_frame_bytes,
                    if live_ok { "ok" } else { "FAIL" }
                );
                ok &= live_ok;
            } else {
                kprintln!("[capture] live camera: FAIL explicit virtual enable was refused");
                ok = false;
            }
        }
        VideoMode::Uvc | VideoMode::Off => {
            let st = status();
            let refused_ok = video_result == Err(CaptureError::NotAvailable)
                && !st.video.active
                && !st.camera_indicator;
            kprintln!(
                "[capture] live camera: source={} enable_refused={} indicator=0 result={}",
                args.video.as_str(),
                if video_result.is_err() { 1 } else { 0 },
                if refused_ok { "ok" } else { "FAIL" }
            );
            ok &= refused_ok;
        }
    }
    release_all();
    ok
}

/// Explicit microphone enable/disable. `true` starts PCM/WAV recording and
/// raises the visible indicator; `false` stops, finalizes and releases.
pub fn set_microphone(enabled: bool) -> Result<(), CaptureError> {
    if enabled {
        let attempt = {
            let _guard = InterruptGuard::new();
            // SAFETY: serialized by the guard; single-core kernel.
            let slot = unsafe { &mut *AUDIO.get() };
            let rt = unsafe { &mut *RUNTIME.get() };
            if slot.is_some() {
                Ok(None)
            } else {
                let args = rt.args;
                let link = match args.audio {
                    AudioMode::Off => Err(CaptureError::NotAvailable),
                    AudioMode::Virtual => Ok(AudioLink::Virtual(VirtualPcmController::new(
                        PcmFormat::CD,
                    ))),
                    AudioMode::Hda => Ok(AudioLink::Hardware(HardwareAudioLink::from_driver())),
                };
                match link {
                    Err(error) => {
                        rt.audio_error = Some(error);
                        Err(error)
                    }
                    Ok(link) => {
                        let wav_cap = ((args.wav_kb as usize) * 1024).clamp(LIVE_WAV_MIN, WAV_CAP);
                        // SAFETY: buffer is free while `slot` is None and is
                        // owned by the session until it is stopped and dropped.
                        let wav = unsafe { wav_slice(wav_cap) };
                        let mut session = AudioCaptureSession::new(link);
                        match session.start(PcmFormat::CD, wav) {
                            Ok(()) => {
                                rt.audio_last = None;
                                rt.audio_error = None;
                                *slot = Some(session);
                                Ok(Some((args.audio, wav_cap)))
                            }
                            Err(error) => {
                                rt.audio_error = Some(error);
                                Err(error)
                            }
                        }
                    }
                }
            }
        };
        match attempt {
            Ok(Some((mode, wav_cap))) => {
                kprintln!(
                    "[capture] microphone ON (explicit enable): source={} format=48000Hz 2ch 16bit wav_buffer={} B indicator=ON",
                    mode.as_str(),
                    wav_cap
                );
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                kprintln!(
                    "[capture] microphone enable refused: {} (hardware untested; no input stream armed; indicator OFF)",
                    error.as_str()
                );
                Err(error)
            }
        }
    } else {
        let outcome = {
            let _guard = InterruptGuard::new();
            // SAFETY: serialized by the guard.
            let slot = unsafe { &mut *AUDIO.get() };
            let rt = unsafe { &mut *RUNTIME.get() };
            match slot.take() {
                None => None,
                Some(mut session) => {
                    let result = session.stop();
                    let summary = session.last_summary();
                    let error = session.last_error().or_else(|| result.err());
                    rt.audio_last = summary;
                    rt.audio_error = error;
                    Some((result, summary))
                }
            }
        };
        match outcome {
            None => Ok(()),
            Some((result, summary)) => {
                match summary {
                    Some(s) => kprintln!(
                        "[capture] microphone OFF (released): wav={} B frames={} overflow={} B crc32={:#010x} indicator=OFF",
                        s.total_bytes, s.frames, s.overflow_bytes, s.crc32
                    ),
                    None => kprintln!("[capture] microphone OFF (released): indicator=OFF"),
                }
                result.map(|_| ())
            }
        }
    }
}

/// Explicit camera preview enable/disable. `true` negotiates UVC and starts
/// preview with the visible indicator; `false` stops and releases.
pub fn set_camera_preview(enabled: bool) -> Result<(), CaptureError> {
    if enabled {
        let attempt = {
            let _guard = InterruptGuard::new();
            // SAFETY: serialized by the guard.
            let slot = unsafe { &mut *VIDEO.get() };
            let rt = unsafe { &mut *RUNTIME.get() };
            sync_usb_topology(rt);
            if slot.is_some() {
                Ok(None)
            } else {
                let args = rt.args;
                if args.video == VideoMode::Off {
                    rt.video_error = Some(CaptureError::NotAvailable);
                    Err(CaptureError::NotAvailable)
                } else if args.video == VideoMode::Uvc {
                    #[cfg(feature = "gui")]
                    {
                        let topology = match crate::usb_worker::topology().and_then(|t| t.slot) {
                            Some(usb_slot) => {
                                let mut descriptor = [0u8; 4096];
                                match crate::usb_worker::copy_uvc_config_descriptor(
                                    usb_slot,
                                    &mut descriptor,
                                ) {
                                    Some(len) => parse_descriptors(&descriptor[..len])
                                        .map(|topology| (usb_slot, topology)),
                                    None => Err(CaptureError::NotAvailable),
                                }
                            }
                            None => Err(CaptureError::NotAvailable),
                        };
                        match topology {
                            Err(error) => {
                                rt.video_error = Some(error);
                                Err(error)
                            }
                            Ok((usb_slot, topology)) => {
                                // The kernel USB stack currently streams UVC
                                // over isochronous IN endpoints only. Reject
                                // bulk/other cameras explicitly before issuing
                                // Probe/Commit.
                                let iso = topology.streaming_endpoint.is_some_and(|ep| {
                                    ep.transfer == EndpointTransfer::Isochronous
                                });
                                if !iso {
                                    let error = CaptureError::Unsupported;
                                    rt.video_error = Some(error);
                                    Err(error)
                                } else {
                                    let transport = RawUsbUvcTransport::new(usb_slot);
                                    // SAFETY: frame buffer is free while no
                                    // session is active; owned until dropped.
                                    let frame = unsafe { frame_slice() };
                                    let camera = UvcCamera::new(
                                        transport,
                                        topology,
                                        frame,
                                        SourceKind::Hardware,
                                        Verification::HardwareUntested,
                                        "USB Video Class camera (xHCI UVC)",
                                    );
                                    let mut session =
                                        VideoPreviewSession::new(VideoLink::Usb(camera));
                                    match session.start(VideoConfig::PREVIEW) {
                                        Ok(selected) => {
                                            rt.video_frames = 0;
                                            rt.video_dropped = 0;
                                            rt.video_bad = 0;
                                            rt.video_last = None;
                                            rt.video_error = None;
                                            let cap = session
                                                .controller()
                                                .info()
                                                .max_frame_bytes;
                                            *slot = Some(session);
                                            Ok(Some((args.video, Some(selected), cap)))
                                        }
                                        Err(error) => {
                                            rt.video_error = Some(error);
                                            Err(error)
                                        }
                                    }
                                }
                            }
                        }
                    }
                    #[cfg(not(feature = "gui"))]
                    {
                        let mut link = VideoLink::Hardware(HardwareVideoLink);
                        let config = VideoConfig::PREVIEW;
                        match link.start_preview(config) {
                            Ok(selected) => Ok(Some((args.video, Some(selected), 0usize))),
                            Err(error) => {
                                rt.video_error = Some(error);
                                Err(error)
                            }
                        }
                    }
                } else {
                    match parse_descriptors(UVC_DESCRIPTORS) {
                        Ok(topology) => {
                            let transport = VirtualUvcTransport::new(
                                &VIRTUAL_FRAMES,
                                VIRTUAL_WIDTH,
                                VIRTUAL_HEIGHT,
                            );
                            // SAFETY: frame buffer is free while no session is
                            // active; owned by the camera until dropped.
                            let frame = unsafe { frame_slice() };
                            let camera = UvcCamera::new(
                                transport,
                                topology,
                                frame,
                                SourceKind::Virtual,
                                Verification::TransportVerified,
                                "virtual uvc camera (recorded jpeg)",
                            );
                            let mut session = VideoPreviewSession::new(VideoLink::Virtual(camera));
                            let config = VideoConfig {
                                width: VIRTUAL_WIDTH,
                                height: VIRTUAL_HEIGHT,
                                prefer_mjpeg: true,
                                target_fps: 15,
                            };
                            match session.start(config) {
                                Ok(selected) => {
                                    rt.video_frames = 0;
                                    rt.video_dropped = 0;
                                    rt.video_bad = 0;
                                    rt.video_last = None;
                                    rt.video_error = None;
                                    let cap = session.controller().info().max_frame_bytes;
                                    *slot = Some(session);
                                    Ok(Some((args.video, Some(selected), cap)))
                                }
                                Err(error) => {
                                    rt.video_error = Some(error);
                                    Err(error)
                                }
                            }
                        }
                        Err(error) => {
                            rt.video_error = Some(error);
                            Err(error)
                        }
                    }
                }
            }
        };
        match attempt {
            Ok(Some((mode, selected, cap))) => {
                match selected {
                    Some(sel) => kprintln!(
                        "[capture] camera preview ON (explicit enable): source={} format={} {}x{} interval={}00ns endpoint={:#04x} frame_buffer={} B indicator=ON",
                        mode.as_str(),
                        sel.kind.as_str(),
                        sel.width,
                        sel.height,
                        sel.interval_100ns,
                        sel.endpoint.address,
                        cap
                    ),
                    None => kprintln!(
                        "[capture] camera preview ON (explicit enable): source={} indicator=ON",
                        mode.as_str()
                    ),
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                kprintln!(
                    "[capture] camera preview enable refused: {} (hardware untested; no UVC transport armed; indicator OFF)",
                    error.as_str()
                );
                Err(error)
            }
        }
    } else {
        let outcome = {
            let _guard = InterruptGuard::new();
            // SAFETY: serialized by the guard.
            let slot = unsafe { &mut *VIDEO.get() };
            let rt = unsafe { &mut *RUNTIME.get() };
            match slot.take() {
                None => None,
                Some(mut session) => {
                    let result = session.stop();
                    let error = session.last_error().or_else(|| result.err());
                    rt.video_error = error;
                    Some((result, rt.video_frames, rt.video_dropped, rt.video_bad))
                }
            }
        };
        #[cfg(feature = "gui")]
        crate::usb_worker::clear_uvc_stream();
        match outcome {
            None => Ok(()),
            Some((result, frames, dropped, bad)) => {
                kprintln!(
                    "[capture] camera preview OFF (released): frames={} dropped={} bad={} indicator=OFF",
                    frames, dropped, bad
                );
                result
            }
        }
    }
}

/// Stop both streams and release every resource.
pub fn release_all() {
    let _ = set_microphone(false);
    let _ = set_camera_preview(false);
}

/// Pump active streams. Cheap when everything is off; called from the GUI
/// main loop (and by the selftest live cycle).
pub fn poll() {
    let mut audio_failed_print: Option<CaptureError> = None;
    let mut video_failed_print: Option<CaptureError> = None;
    let mut first_frame_print: Option<(FrameInfo, u64)> = None;
    {
        let _guard = InterruptGuard::new();
        // SAFETY: serialized by the guard.
        let audio_slot = unsafe { &mut *AUDIO.get() };
        let rt = unsafe { &mut *RUNTIME.get() };
        if let Some(session) = audio_slot.as_mut() {
            if let Err(error) = session.drain(8) {
                let finished = audio_slot.take().expect("session present");
                let summary = finished.last_summary();
                let reported = finished.last_error().or(Some(error));
                rt.audio_last = summary;
                rt.audio_error = reported;
                audio_failed_print = Some(error);
            }
        }
        // SAFETY: serialized by the guard.
        let video_slot = unsafe { &mut *VIDEO.get() };
        if let Some(session) = video_slot.as_mut() {
            let mut failed = None;
            for _ in 0..2 {
                match session.poll() {
                    Ok(Some(info)) => {
                        rt.video_frames = rt.video_frames.saturating_add(1);
                        rt.video_last = Some(info);
                        if rt.video_frames == 1 || rt.video_frames % 30 == 0 {
                            first_frame_print = Some((info, rt.video_frames));
                        }
                    }
                    Ok(None) => break,
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                }
            }
            if let Some(error) = failed {
                let finished = video_slot.take().expect("session present");
                rt.video_error = Some(error);
                drop(finished);
                #[cfg(feature = "gui")]
                crate::usb_worker::clear_uvc_stream();
                video_failed_print = Some(error);
            } else if let Some(session) = video_slot.as_ref() {
                let stats = session.controller().stats_for_status();
                rt.video_dropped = stats.0;
                rt.video_bad = stats.1;
            }
        }
    }
    if let Some(error) = audio_failed_print {
        kprintln!(
            "[capture] microphone stopped on link error: {} (released, indicator OFF)",
            error.as_str()
        );
    }
    if let Some(error) = video_failed_print {
        kprintln!(
            "[capture] camera preview stopped on link error: {} (released, indicator OFF)",
            error.as_str()
        );
    }
    if let Some((info, count)) = first_frame_print {
        kprintln!(
            "[capture] preview frame {}: {} {}x{} {} B pts={} fid={}",
            count,
            info.kind.as_str(),
            info.width,
            info.height,
            info.bytes,
            info.pts.unwrap_or(0),
            info.fid as u8
        );
    }
}

/// Current capture snapshot for system properties and diagnostics.
pub fn status() -> CaptureStatus {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard; sessions are only mutated under it.
    let audio_slot = unsafe { &*AUDIO.get() };
    let video_slot = unsafe { &*VIDEO.get() };
    let rt = unsafe { &mut *RUNTIME.get() };
    sync_usb_topology(rt);
    let rt: &Runtime = rt;
    let mut out = CaptureStatus::default();

    // --- Audio --------------------------------------------------------
    out.audio.source = match rt.args.audio {
        AudioMode::Off => SourceKind::None,
        AudioMode::Virtual => SourceKind::Virtual,
        AudioMode::Hda => SourceKind::Hardware,
    };
    out.audio.verification = match rt.args.audio {
        AudioMode::Virtual => Verification::TransportVerified,
        AudioMode::Hda | AudioMode::Off => Verification::HardwareUntested,
    };
    out.audio.link = match rt.args.audio {
        AudioMode::Off => LinkState::Detached,
        AudioMode::Virtual => LinkState::Idle,
        AudioMode::Hda => {
            if crate::audio::capture_status().count > 0 {
                LinkState::Idle
            } else {
                LinkState::Detached
            }
        }
    };
    if let Some(session) = audio_slot.as_ref() {
        out.audio.active = true;
        out.microphone_indicator = true;
        let info = session.controller().info();
        out.audio.source = info.source;
        out.audio.verification = info.verification;
        out.audio.link = session.controller().state();
        out.audio.bytes_recorded = session.accepted_bytes();
        out.audio.frames_recorded =
            session.accepted_bytes() / PcmFormat::CD.frame_bytes() as u64;
        out.audio.overflow_bytes = session.last_summary().map(|s| s.overflow_bytes).unwrap_or(0);
        out.audio.last_error = session.last_error();
    } else {
        if let Some(summary) = rt.audio_last {
            out.audio.bytes_recorded = summary.data_bytes as u64;
            out.audio.frames_recorded = summary.frames;
            out.audio.overflow_bytes = summary.overflow_bytes;
            out.audio.finalized_bytes = summary.total_bytes as u64;
            out.audio.last_crc32 = summary.crc32;
        }
        out.audio.last_error = rt.audio_error;
    }

    // --- Video --------------------------------------------------------
    out.video.source = match rt.args.video {
        VideoMode::Off => SourceKind::None,
        VideoMode::Virtual => SourceKind::Virtual,
        VideoMode::Uvc => SourceKind::Hardware,
    };
    out.video.verification = match rt.args.video {
        VideoMode::Virtual => Verification::TransportVerified,
        VideoMode::Uvc | VideoMode::Off => Verification::HardwareUntested,
    };
    out.video.link = match rt.args.video {
        VideoMode::Off => LinkState::Detached,
        VideoMode::Uvc => {
            if rt.usb_slot.is_some() {
                LinkState::Idle
            } else {
                LinkState::Detached
            }
        }
        VideoMode::Virtual => LinkState::Idle,
    };
    if let Some(session) = video_slot.as_ref() {
        out.video.active = true;
        out.camera_indicator = true;
        let info = session.controller().info();
        out.video.source = info.source;
        out.video.verification = info.verification;
        out.video.link = session.controller().state();
    }
    out.video.frames = rt.video_frames;
    out.video.dropped = rt.video_dropped;
    out.video.bad_frames = rt.video_bad;
    if let Some(info) = rt.video_last {
        out.video.width = info.width;
        out.video.height = info.height;
        out.video.last_frame_bytes = info.bytes;
        out.video.last_sequence = info.sequence;
    }
    out.video.last_error = rt.video_error;
    out.microphone_indicator = out.audio.active;
    out.camera_indicator = out.video.active;
    out
}

/// Fixed-buffer status lines for system properties and serial diagnostics.
pub fn status_lines() -> StatusLines {
    render_status_lines(&status())
}

/// Honest availability snapshot for shell-ui device selectors.
pub fn availability() -> CaptureAvailability {
    let st = status();
    let hda_points = crate::audio::capture_status().count;
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the interrupt guard.
    let rt = unsafe { &mut *RUNTIME.get() };
    sync_usb_topology(rt);
    let rt: &Runtime = rt;
    let uvc_attached = rt.usb_slot.is_some();
    CaptureAvailability {
        initialized: rt.initialized,
        audio_mode: rt.args.audio,
        video_mode: rt.args.video,
        microphone_device_count: 0,
        camera_device_count: if uvc_attached { 1 } else { 0 },
        hda_capture_points: hda_points,
        usb_service_bound: rt.usb_attached,
        microphone_stream_available: rt.args.audio == AudioMode::Virtual,
        camera_stream_available: rt.args.video == VideoMode::Virtual
            || (rt.args.video == VideoMode::Uvc && uvc_attached),
        selection_has_effect: false,
        microphone_source: st.audio.source,
        camera_source: st.video.source,
        microphone_verification: st.audio.verification,
        camera_verification: st.video.verification,
    }
}

/// Test hook for adapters: true while a microphone session is active.
pub fn microphone_active() -> bool {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    unsafe { (*AUDIO.get()).is_some() }
}

/// Test hook for adapters: true while a camera preview session is active.
pub fn camera_active() -> bool {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    unsafe { (*VIDEO.get()).is_some() }
}

/// Last configuration parse error, if the fw_cfg string was rejected.
pub fn config_error() -> Option<&'static str> {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    unsafe { (*RUNTIME.get()).config_error }
}

/// Size in bytes of the first UVC device's configuration descriptor, or 0
/// when no UVC device has been enumerated.
pub fn uvc_descriptor_bytes() -> usize {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    let rt = unsafe { &mut *RUNTIME.get() };
    sync_usb_topology(rt);
    rt.usb_descriptor_bytes
}

/// Report of the boot-time virtual selftest (`selftest=1`), if it ran.
pub fn last_selftest_report() -> Option<SelftestReport> {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    unsafe { (*RUNTIME.get()).last_selftest }
}

/// Whether the boot-time live-runtime cycle (`selftest=1`) passed.
pub fn last_live_ok() -> bool {
    let _guard = InterruptGuard::new();
    // SAFETY: serialized by the guard.
    unsafe { (*RUNTIME.get()).last_live_ok }
}

/// Ready-made `rustos_gui::system::CaptureInfo` for the Settings/Properties
/// window. `release`/`shell-ui` only need to call
/// `ui.system.set_capture(crate::capture::system_capture_info())` on refresh
/// and dispatch `SystemAction::SetMicrophoneEnabled` /
/// `SetCameraEnabled` to `set_microphone` / `set_camera_preview`.
///
/// Device selectors only list stream-capable sources. A real UVC camera is
/// listed only after xHCI enumerated it and the USB worker published its
/// topology; a virtual source is listed only in an explicit virtual test
/// configuration. HDA ADC attachment points are advertised in `detail` but
/// never offered as a selectable microphone because `rustos-audio` does not
/// arm an input stream.
pub fn system_capture_info() -> rustos_gui::system::CaptureInfo {
    use rustos_gui::system::CaptureInfo;
    let st = status();
    let av = availability();
    let mut info = CaptureInfo::new();
    info.initialized = av.initialized;
    info.microphone_available = av.microphone_stream_available;
    info.camera_available = av.camera_stream_available;
    info.microphone_active = st.microphone_indicator;
    info.camera_active = st.camera_indicator;

    match av.audio_mode {
        AudioMode::Virtual => {
            if info.push_microphone("Virtual PCM (synthetic)", "transport verified") {
                info.selected_microphone = Some(0);
            }
        }
        // HDA ADC points are reported in `detail`, not as an available
        // device: rustos-audio exposes them read-only and arms no input.
        AudioMode::Hda | AudioMode::Off => {}
    }
    match av.video_mode {
        VideoMode::Virtual => {
            if info.push_camera("Virtual UVC camera", "MJPEG 64x48 verified") {
                info.selected_camera = Some(0);
            }
        }
        VideoMode::Uvc => {
            if av.camera_device_count > 0 {
                if info.push_camera("USB Video Class camera", "detected; untested") {
                    info.selected_camera = Some(0);
                }
            }
        }
        VideoMode::Off => {}
    }

    let detail = if !av.initialized {
        "capture service not initialized"
    } else if st.microphone_indicator && st.camera_indicator {
        "REC + camera preview ON"
    } else if st.microphone_indicator {
        "microphone REC (indicator ON)"
    } else if st.camera_indicator {
        "camera preview ON"
    } else if av.audio_mode == AudioMode::Virtual || av.video_mode == VideoMode::Virtual {
        "virtual test source; capture off"
    } else if av.audio_mode == AudioMode::Hda {
        if av.hda_capture_points > 0 {
            if av.video_mode == VideoMode::Uvc {
                "HDA unarmed; UVC off (untested)"
            } else {
                "HDA ADC points present; input unarmed"
            }
        } else if av.video_mode == VideoMode::Uvc {
            "HDA unavailable; UVC off (untested)"
        } else {
            "HDA input unavailable (no ADC)"
        }
    } else if av.video_mode == VideoMode::Uvc {
        if av.camera_device_count > 0 {
            "UVC camera detected; preview off"
        } else if av.usb_service_bound {
            "No UVC camera enumerated; off"
        } else {
            "UVC untested; USB not bound"
        }
    } else {
        "capture off; explicit enable required"
    };
    info.detail = rustos_gui::system::FixedStr::new(detail);
    info
}

/// Apply capture-related `SystemAction`s emitted by Settings/Properties.
/// Returns `false` for non-capture actions (audio, etc.).
///
/// `SetMicrophoneEnabled` / `SetCameraEnabled` really start or stop the
/// capture link (and are refused honestly when no stream-capable source is
/// configured). `SelectMicrophone` / `SelectCamera` validate the preference
/// against the reported devices; this adapter exposes at most one microphone
/// and one camera, so selecting index 0 is the only valid choice and does
/// not change which hardware is used.
#[cfg(feature = "gui")]
pub fn apply_system_action(action: rustos_gui::system::SystemAction) -> bool {
    use rustos_gui::system::SystemAction;
    match action {
        SystemAction::SetMicrophoneEnabled(enabled) => {
            let _ = set_microphone(enabled);
            true
        }
        SystemAction::SetCameraEnabled(enabled) => {
            let _ = set_camera_preview(enabled);
            true
        }
        SystemAction::SelectMicrophone(index) => {
            let info = system_capture_info();
            match index {
                None => true,
                Some(i) => (i as usize) < info.microphone_count as usize,
            }
        }
        SystemAction::SelectCamera(index) => {
            let info = system_capture_info();
            match index {
                None => true,
                Some(i) => (i as usize) < info.camera_count as usize,
            }
        }
        _ => false,
    }
}
