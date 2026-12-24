//! UVC class driver on top of a USB transport, plus a virtual UVC camera
//! built from recorded frames for deterministic tests.
//!
//! The transport boundary is deliberately small: the USB stack (xHCI) owns
//! enumeration and transfers, capture owns the UVC class state machine
//! (Probe/Commit, SET_INTERFACE alt setting, payload headers, frame assembly
//! and JPEG validation).

use crate::jpeg::validate_frame;
use crate::payload::{AssemblerStats, FrameAssembler};
use crate::state::{CaptureError, LinkState, SourceKind, Verification};
use crate::uvc::{
    PROBE_LEN, ProbeParams, SelectedFormat, SetupPacket, UvcFormatKind, UvcTopology, VideoConfig,
    commit_request, probe_request,
};
use crate::video::{FrameInfo, VideoCaptureController, VideoCaptureInfo};

/// Largest payload transfer buffer the camera keeps for streaming IN data.
pub const PAYLOAD_SCRATCH: usize = 4096;
/// Maximum payload transfers consumed by one `poll_frame` call.
pub const MAX_PAYLOADS_PER_POLL: usize = 64;

/// USB transport required by the UVC class driver.
///
/// The xHCI adapter implements this over control/bulk/interrupt/isochronous
/// endpoints; [`VirtualUvcTransport`] implements it from recorded frames.
pub trait UvcTransport {
    /// Control transfer device-to-host (IN).
    fn control_in(&mut self, setup: SetupPacket, data: &mut [u8]) -> Result<usize, CaptureError>;
    /// Control transfer host-to-device (OUT).
    fn control_out(&mut self, setup: SetupPacket, data: &[u8]) -> Result<(), CaptureError>;
    /// Select an alternate setting for an interface (`alt = 0` stops
    /// streaming, `alt = 1..` starts the isochronous endpoint).
    fn set_interface(&mut self, interface: u8, alt: u8) -> Result<(), CaptureError>;
    /// Non-blocking read of one payload transfer; `Ok(0)` means none pending.
    fn read_payload(&mut self, out: &mut [u8]) -> Result<usize, CaptureError>;
}

/// Counters of a [`UvcCamera`], useful for diagnostics and tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UvcCameraStats {
    /// Successful preview starts.
    pub start_count: u32,
    /// Stop/release transitions.
    pub stop_count: u32,
    /// Payload headers that failed to parse.
    pub payload_errors: u64,
    /// Complete frames rejected by JPEG/YUY2 validation.
    pub bad_frames: u64,
    /// UVC control transfers issued.
    pub control_transfers: u32,
    /// SET_INTERFACE calls issued (stream start + release).
    pub set_interface_calls: u32,
    /// Frame assembler counters.
    pub assembler: AssemblerStats,
}

/// UVC camera driver: negotiate a format, stream payloads, reassemble and
/// validate frames into the caller-provided frame buffer.
pub struct UvcCamera<'a, T: UvcTransport> {
    transport: T,
    topology: UvcTopology,
    frame_buf: &'a mut [u8],
    scratch: [u8; PAYLOAD_SCRATCH],
    assembler: FrameAssembler,
    state: LinkState,
    selected: Option<SelectedFormat>,
    frame_info: Option<FrameInfo>,
    source: SourceKind,
    verification: Verification,
    label: &'static str,
    sequence: u32,
    start_count: u32,
    stop_count: u32,
    control_transfers: u32,
    set_interface_calls: u32,
    payload_errors: u64,
    bad_frames: u64,
    last_error: Option<CaptureError>,
}

impl<'a, T: UvcTransport> UvcCamera<'a, T> {
    /// Build a camera from a parsed descriptor topology and a frame buffer.
    pub fn new(
        transport: T,
        topology: UvcTopology,
        frame_buf: &'a mut [u8],
        source: SourceKind,
        verification: Verification,
        label: &'static str,
    ) -> Self {
        Self {
            transport,
            topology,
            frame_buf,
            scratch: [0; PAYLOAD_SCRATCH],
            assembler: FrameAssembler::new(),
            state: LinkState::Idle,
            selected: None,
            frame_info: None,
            source,
            verification,
            label,
            sequence: 0,
            start_count: 0,
            stop_count: 0,
            control_transfers: 0,
            set_interface_calls: 0,
            payload_errors: 0,
            bad_frames: 0,
            last_error: None,
        }
    }

    /// Parsed device topology.
    pub fn topology(&self) -> &UvcTopology {
        &self.topology
    }

    /// Underlying transport.
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutable transport (tests/diagnostics only).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Last driver error.
    pub fn last_error(&self) -> Option<CaptureError> {
        self.last_error
    }

    /// Driver counters.
    pub fn stats(&self) -> UvcCameraStats {
        UvcCameraStats {
            start_count: self.start_count,
            stop_count: self.stop_count,
            payload_errors: self.payload_errors,
            bad_frames: self.bad_frames,
            control_transfers: self.control_transfers,
            set_interface_calls: self.set_interface_calls,
            assembler: self.assembler.stats(),
        }
    }

    fn abort_start(&mut self, vs_interface: u8, error: CaptureError) -> CaptureError {
        if let Err(stop_error) = self.transport.set_interface(vs_interface, 0) {
            self.last_error = Some(stop_error);
        } else {
            self.last_error = Some(error);
        }
        self.set_interface_calls += 1;
        self.state = LinkState::Idle;
        self.selected = None;
        self.frame_info = None;
        self.assembler.reset();
        error
    }
}

impl<'a, T: UvcTransport> VideoCaptureController for UvcCamera<'a, T> {
    fn info(&self) -> VideoCaptureInfo {
        VideoCaptureInfo {
            source: self.source,
            verification: self.verification,
            label: self.label,
            max_frame_bytes: self.frame_buf.len(),
        }
    }

    fn state(&self) -> LinkState {
        self.state
    }

    fn start_preview(&mut self, config: VideoConfig) -> Result<SelectedFormat, CaptureError> {
        if self.state == LinkState::Streaming {
            return Err(CaptureError::AlreadyActive);
        }
        let mut selected = match self.topology.select(config) {
            Ok(selected) => selected,
            Err(error) => {
                self.last_error = Some(error);
                return Err(error);
            }
        };
        let Some(vs_interface) = self.topology.vs_interface else {
            self.last_error = Some(CaptureError::NotAvailable);
            return Err(CaptureError::NotAvailable);
        };
        let streaming_alt = self.topology.vs_streaming_alt;
        if self.frame_buf.len() < selected.frame.max_frame_bytes as usize {
            self.last_error = Some(CaptureError::BufferTooSmall);
            return Err(CaptureError::BufferTooSmall);
        }

        // 1. SET_CUR PROBE.
        let requested = ProbeParams::for_selection(&selected);
        self.control_transfers += 1;
        if let Err(error) = self
            .transport
            .control_out(probe_request(true, vs_interface), &requested.encode())
        {
            return Err(self.abort_start(vs_interface, error));
        }

        // 2. GET_CUR PROBE: accept the device's negotiated values.
        let mut probe_buf = [0u8; PROBE_LEN];
        self.control_transfers += 1;
        let probe_read = match self
            .transport
            .control_in(probe_request(false, vs_interface), &mut probe_buf)
        {
            Ok(read) => read,
            Err(error) => return Err(self.abort_start(vs_interface, error)),
        };
        if probe_read < PROBE_LEN {
            return Err(self.abort_start(vs_interface, CaptureError::Truncated));
        }
        let negotiated = match ProbeParams::decode(&probe_buf) {
            Ok(params) => params,
            Err(error) => return Err(self.abort_start(vs_interface, error)),
        };
        // A zero index means "keep what was requested"; otherwise the device
        // must agree with the selected format and frame.
        if negotiated.format_index != 0 && negotiated.format_index != selected.format_index {
            return Err(self.abort_start(vs_interface, CaptureError::Protocol));
        }
        if negotiated.frame_index != 0 && negotiated.frame_index != selected.frame_index {
            return Err(self.abort_start(vs_interface, CaptureError::Protocol));
        }
        let mut committed = negotiated;
        committed.format_index = selected.format_index;
        committed.frame_index = selected.frame_index;
        if committed.frame_interval == 0 {
            committed.frame_interval = selected.interval_100ns;
        }
        if committed.max_video_frame_size == 0 {
            committed.max_video_frame_size = selected.max_frame_bytes;
        }
        if committed.max_payload_transfer_size == 0 {
            committed.max_payload_transfer_size = selected.max_payload_bytes;
        }
        if committed.max_video_frame_size as usize > self.frame_buf.len() {
            return Err(self.abort_start(vs_interface, CaptureError::BufferTooSmall));
        }
        selected.interval_100ns = committed.frame_interval;
        selected.max_frame_bytes = committed.max_video_frame_size;
        selected.max_payload_bytes = committed.max_payload_transfer_size;

        // 3. SET_CUR COMMIT with the negotiated parameters.
        self.control_transfers += 1;
        if let Err(error) = self
            .transport
            .control_out(commit_request(vs_interface), &committed.encode())
        {
            return Err(self.abort_start(vs_interface, error));
        }

        // 4. Select the streaming alternate setting.
        self.set_interface_calls += 1;
        if let Err(error) = self.transport.set_interface(vs_interface, streaming_alt) {
            return Err(self.abort_start(vs_interface, error));
        }

        self.assembler.reset();
        self.frame_info = None;
        self.selected = Some(selected);
        self.state = LinkState::Streaming;
        self.start_count += 1;
        self.last_error = None;
        Ok(selected)
    }

    fn stop_preview(&mut self) -> Result<(), CaptureError> {
        match self.state {
            LinkState::Idle | LinkState::Detached => return Ok(()),
            LinkState::Error => {
                self.state = LinkState::Idle;
                self.selected = None;
                self.frame_info = None;
                self.assembler.reset();
                self.stop_count += 1;
                return Ok(());
            }
            LinkState::Streaming => {}
        }
        let vs_interface = self.topology.vs_interface.unwrap_or(0);
        self.set_interface_calls += 1;
        let result = self.transport.set_interface(vs_interface, 0);
        self.selected = None;
        self.frame_info = None;
        self.assembler.reset();
        self.stop_count += 1;
        match result {
            Ok(()) => {
                self.state = LinkState::Idle;
                Ok(())
            }
            Err(error) => {
                self.state = LinkState::Error;
                self.last_error = Some(error);
                Err(error)
            }
        }
    }

    fn poll_frame(&mut self) -> Result<Option<FrameInfo>, CaptureError> {
        let Some(selected) = self.selected else {
            return Ok(None);
        };
        if self.state != LinkState::Streaming {
            return Ok(None);
        }
        let vs_interface = self.topology.vs_interface.unwrap_or(0);
        for _ in 0..MAX_PAYLOADS_PER_POLL {
            let read = match self.transport.read_payload(&mut self.scratch) {
                Ok(read) => read.min(self.scratch.len()),
                Err(error) => {
                    self.last_error = Some(error);
                    self.state = LinkState::Error;
                    self.frame_info = None;
                    self.selected = None;
                    self.assembler.reset_frame();
                    self.set_interface_calls += 1;
                    let _ = self.transport.set_interface(vs_interface, 0);
                    return Err(error);
                }
            };
            if read == 0 {
                return Ok(None);
            }
            let pushed = {
                let Self {
                    assembler,
                    scratch,
                    frame_buf,
                    ..
                } = self;
                assembler.push(&scratch[..read], &mut **frame_buf)
            };
            let meta = match pushed {
                Ok(Some(meta)) => meta,
                Ok(None) => continue,
                Err(_) => {
                    self.payload_errors += 1;
                    continue;
                }
            };
            let valid = match selected.kind {
                UvcFormatKind::Mjpeg => {
                    validate_frame(&self.frame_buf[..meta.bytes], selected.width, selected.height)
                        .is_ok()
                }
                UvcFormatKind::Yuy2 => {
                    meta.bytes == selected.width as usize * selected.height as usize * 2
                }
                UvcFormatKind::Other => false,
            };
            if !valid {
                self.bad_frames += 1;
                continue;
            }
            self.sequence = self.sequence.wrapping_add(1);
            let info = FrameInfo {
                sequence: self.sequence,
                bytes: meta.bytes,
                width: selected.width,
                height: selected.height,
                kind: selected.kind,
                pts: meta.pts,
                fid: meta.fid,
            };
            self.frame_info = Some(info);
            return Ok(Some(info));
        }
        Ok(None)
    }

    fn frame(&self) -> &[u8] {
        match self.frame_info {
            Some(info) => {
                let len = info.bytes.min(self.frame_buf.len());
                &self.frame_buf[..len]
            }
            None => &[],
        }
    }

    fn frame_info(&self) -> Option<FrameInfo> {
        self.frame_info
    }
}

/// Virtual UVC camera transport that streams recorded JPEG frames using real
/// UVC Probe/Commit payloads and payload headers. No hardware is touched.
pub struct VirtualUvcTransport {
    frames: &'static [&'static [u8]],
    vs_interface: u8,
    streaming_alt: u8,
    payload_budget: u16,
    probe: ProbeParams,
    probe_set: bool,
    committed: bool,
    alt: u8,
    streaming: bool,
    next_frame: usize,
    offset: usize,
    fid: bool,
    pts_ms: u32,
    frame_interval_ms: u32,
    control_calls: u32,
    set_interface_calls: u32,
    payload_calls: u64,
    emitted_payloads: u64,
    fail_after_payloads: Option<u64>,
}

impl VirtualUvcTransport {
    /// Create a virtual camera over recorded JPEG frames. The defaults match
    /// the recorded descriptor fixture: VS interface 1, alternate setting 1,
    /// 512-byte payload transfers, format 1 / frame 1.
    pub fn new(frames: &'static [&'static [u8]], width: u16, height: u16) -> Self {
        let max_frame = (width as u32) * (height as u32) * 2;
        let probe = ProbeParams {
            hint: 0x0001,
            format_index: 1,
            frame_index: 1,
            frame_interval: 666_666,
            key_frame_rate: 0,
            p_frame_rate: 0,
            comp_quality: 0,
            comp_window_size: 0,
            delay: 0,
            max_video_frame_size: max_frame,
            max_payload_transfer_size: 1024,
            clock_frequency: 48_000_000,
            framing_info: 0,
            preferred_version: 0x10,
            min_version: 0x00,
            max_version: 0x10,
        };
        Self {
            frames,
            vs_interface: 1,
            streaming_alt: 1,
            payload_budget: 512,
            probe,
            probe_set: false,
            committed: false,
            alt: 0,
            streaming: false,
            next_frame: 0,
            offset: 0,
            fid: false,
            pts_ms: 0,
            frame_interval_ms: 66,
            control_calls: 0,
            set_interface_calls: 0,
            payload_calls: 0,
            emitted_payloads: 0,
            fail_after_payloads: None,
        }
    }

    /// Override the interface/alt-setting numbers.
    pub fn with_interfaces(mut self, vs_interface: u8, streaming_alt: u8) -> Self {
        self.vs_interface = vs_interface;
        self.streaming_alt = streaming_alt;
        self
    }

    /// Override the payload transfer size (header + data).
    pub fn with_payload_budget(mut self, bytes: u16) -> Self {
        self.payload_budget = bytes.max(32);
        self
    }

    /// Test hook: fail with `Transport` after `payloads` successful reads.
    pub fn inject_fault_after(&mut self, payloads: u64) {
        self.fail_after_payloads = Some(payloads);
    }

    /// Current negotiated probe parameters.
    pub fn probe(&self) -> ProbeParams {
        self.probe
    }

    /// Control transfers handled.
    pub fn control_calls(&self) -> u32 {
        self.control_calls
    }

    /// SET_INTERFACE calls handled.
    pub fn set_interface_calls(&self) -> u32 {
        self.set_interface_calls
    }

    /// `read_payload` calls.
    pub fn payload_calls(&self) -> u64 {
        self.payload_calls
    }

    /// Payload transfers actually emitted.
    pub fn emitted_payloads(&self) -> u64 {
        self.emitted_payloads
    }

    /// Whether the streaming alternate setting is selected.
    pub fn is_streaming(&self) -> bool {
        self.streaming
    }

    /// Current alternate setting.
    pub fn alt(&self) -> u8 {
        self.alt
    }

    /// Whether a Commit request was accepted for the current probe.
    pub fn committed(&self) -> bool {
        self.committed
    }
}

fn default_probe() -> ProbeParams {
    ProbeParams {
        hint: 0x0001,
        format_index: 1,
        frame_index: 1,
        frame_interval: 666_666,
        key_frame_rate: 0,
        p_frame_rate: 0,
        comp_quality: 0,
        comp_window_size: 0,
        delay: 0,
        max_video_frame_size: 6144,
        max_payload_transfer_size: 1024,
        clock_frequency: 48_000_000,
        framing_info: 0,
        preferred_version: 0x10,
        min_version: 0x00,
        max_version: 0x10,
    }
}

impl UvcTransport for VirtualUvcTransport {
    fn control_in(&mut self, setup: SetupPacket, data: &mut [u8]) -> Result<usize, CaptureError> {
        self.control_calls += 1;
        if setup.request_type != 0xA1 || setup.index != self.vs_interface as u16 {
            return Err(CaptureError::Protocol);
        }
        if data.len() < PROBE_LEN || setup.length as usize != PROBE_LEN {
            return Err(CaptureError::BufferTooSmall);
        }
        let selector = (setup.value >> 8) as u8;
        let params = match (selector, setup.request) {
            (0x01, 0x81) | (0x02, 0x81) => self.probe,             // GET_CUR
            (0x01, 0x87) => default_probe(),                       // GET_DEF
            _ => return Err(CaptureError::Unsupported),
        };
        data[..PROBE_LEN].copy_from_slice(&params.encode());
        Ok(PROBE_LEN)
    }

    fn control_out(&mut self, setup: SetupPacket, data: &[u8]) -> Result<(), CaptureError> {
        self.control_calls += 1;
        if setup.request_type != 0x21
            || setup.request != 0x01
            || setup.index != self.vs_interface as u16
            || data.len() != PROBE_LEN
        {
            return Err(CaptureError::Protocol);
        }
        let params = ProbeParams::decode(data)?;
        let selector = (setup.value >> 8) as u8;
        match selector {
            0x01 => {
                if params.format_index == 0 || params.frame_index == 0 || params.frame_interval == 0 {
                    return Err(CaptureError::Protocol);
                }
                self.probe = params;
                self.probe_set = true;
                self.committed = false;
                Ok(())
            }
            0x02 => {
                if !self.probe_set {
                    return Err(CaptureError::Protocol);
                }
                if params.format_index != self.probe.format_index
                    || params.frame_index != self.probe.frame_index
                {
                    return Err(CaptureError::Protocol);
                }
                self.probe = params;
                self.committed = true;
                self.frame_interval_ms = ((params.frame_interval + 5_000) / 10_000).max(1);
                Ok(())
            }
            _ => Err(CaptureError::Unsupported),
        }
    }

    fn set_interface(&mut self, interface: u8, alt: u8) -> Result<(), CaptureError> {
        self.set_interface_calls += 1;
        if interface != self.vs_interface {
            return Err(CaptureError::Unsupported);
        }
        if alt == self.streaming_alt {
            if !self.committed {
                return Err(CaptureError::Protocol);
            }
            self.alt = alt;
            self.streaming = true;
            self.next_frame = 0;
            self.offset = 0;
            self.fid = false;
            self.pts_ms = 0;
            Ok(())
        } else if alt == 0 {
            self.alt = 0;
            self.streaming = false;
            self.committed = false;
            self.probe_set = false;
            self.offset = 0;
            Ok(())
        } else {
            Err(CaptureError::Unsupported)
        }
    }

    fn read_payload(&mut self, out: &mut [u8]) -> Result<usize, CaptureError> {
        self.payload_calls += 1;
        if !self.streaming {
            return Ok(0);
        }
        if let Some(limit) = self.fail_after_payloads
            && self.emitted_payloads >= limit
        {
            return Err(CaptureError::Transport);
        }
        if self.frames.is_empty() {
            return Err(CaptureError::NotAvailable);
        }
        let frame = self.frames[self.next_frame % self.frames.len()];
        if frame.is_empty() || self.offset >= frame.len() {
            return Err(CaptureError::InvalidData);
        }
        let remaining = frame.len() - self.offset;
        let data_budget = (self.payload_budget as usize).saturating_sub(6).max(1);
        let chunk = remaining.min(data_budget);
        let total = 6 + chunk;
        if out.len() < total {
            return Err(CaptureError::BufferTooSmall);
        }
        let last = self.offset + chunk >= frame.len();
        let mut flags = crate::payload::FLAG_PTS;
        if self.fid {
            flags |= crate::payload::FLAG_FID;
        }
        if last {
            flags |= crate::payload::FLAG_EOF;
        }
        out[0] = 6;
        out[1] = flags;
        out[2..6].copy_from_slice(&self.pts_ms.to_le_bytes());
        out[6..total].copy_from_slice(&frame[self.offset..self.offset + chunk]);
        self.offset += chunk;
        if last {
            self.offset = 0;
            self.next_frame += 1;
            self.fid = !self.fid;
            self.pts_ms = self.pts_ms.wrapping_add(self.frame_interval_ms);
        }
        self.emitted_payloads += 1;
        Ok(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jpeg::inspect_jpeg;
    use crate::uvc::parse_descriptors;
    use crate::video::VideoPreviewSession;

    const DESCRIPTORS: &[u8] = include_bytes!("../testdata/uvc_descriptors.bin");
    const FRAME_A: &[u8] = include_bytes!("../testdata/frame_64x48.jpg");
    const FRAME_B: &[u8] = include_bytes!("../testdata/frame_64x48_b.jpg");
    static FRAMES: [&[u8]; 2] = [FRAME_A, FRAME_B];

    fn virtual_camera<'a>(
        buf: &'a mut [u8],
    ) -> UvcCamera<'a, VirtualUvcTransport> {
        let topology = parse_descriptors(DESCRIPTORS).unwrap();
        let transport = VirtualUvcTransport::new(&FRAMES, 64, 48);
        UvcCamera::new(
            transport,
            topology,
            buf,
            SourceKind::Virtual,
            Verification::TransportVerified,
            "virtual uvc camera (recorded jpeg)",
        )
    }

    fn config_64() -> VideoConfig {
        VideoConfig {
            width: 64,
            height: 48,
            prefer_mjpeg: true,
            target_fps: 15,
        }
    }

    #[test]
    fn preview_starts_off_and_never_touches_transport() {
        let mut buf = vec![0u8; 64 * 1024];
        let mut session = VideoPreviewSession::new(virtual_camera(&mut buf));
        assert!(!session.is_previewing());
        assert_eq!(session.poll().unwrap(), None);
        assert_eq!(session.stop().unwrap(), ());
        assert!(session.frame().is_empty());
        assert_eq!(session.frame_info(), None);
        let stats = session.controller().stats();
        assert_eq!(stats.control_transfers, 0);
        assert_eq!(stats.set_interface_calls, 0);
        assert_eq!(stats.start_count, 0);
        assert_eq!(session.controller().transport().control_calls(), 0);
        assert_eq!(session.controller().transport().payload_calls(), 0);
        assert_eq!(session.controller().state(), LinkState::Idle);
        let info = session.controller().info();
        assert_eq!(info.source, SourceKind::Virtual);
        assert_eq!(info.verification, Verification::TransportVerified);
        assert_eq!(info.max_frame_bytes, 64 * 1024);
    }

    #[test]
    fn virtual_uvc_camera_negotiates_and_previews_frames() {
        let mut buf = vec![0u8; 64 * 1024];
        let mut session = VideoPreviewSession::new(virtual_camera(&mut buf));
        let selected = session.start(config_64()).unwrap();
        assert_eq!(selected.kind, UvcFormatKind::Mjpeg);
        assert_eq!(selected.format_index, 1);
        assert_eq!(selected.frame_index, 1);
        assert_eq!((selected.width, selected.height), (64, 48));
        assert_eq!(selected.interval_100ns, 666_666);
        assert!(session.is_previewing());
        let stats = session.controller().stats();
        assert_eq!(stats.start_count, 1);
        assert_eq!(stats.control_transfers, 3); // SET probe, GET probe, COMMIT
        assert_eq!(stats.set_interface_calls, 1);
        assert!(session.controller().transport().is_streaming());
        assert_eq!(session.controller().transport().alt(), 1);
        assert!(session.controller().transport().committed());
        // The probe that was committed matches the selection.
        let probe = session.controller().transport().probe();
        assert_eq!(probe.format_index, 1);
        assert_eq!(probe.frame_index, 1);
        assert_eq!(probe.frame_interval, 666_666);
        assert_eq!(probe.max_video_frame_size, 6144);
        assert_eq!(probe.max_payload_transfer_size, 1024);

        // First frame: recorded frame A, split into 512-byte payloads.
        let mut first = None;
        for _ in 0..16 {
            if let Some(info) = session.poll().unwrap() {
                first = Some(info);
                break;
            }
        }
        let first = first.expect("first preview frame");
        assert_eq!(first.sequence, 1);
        assert_eq!(first.bytes, FRAME_A.len());
        assert_eq!((first.width, first.height), (64, 48));
        assert_eq!(first.kind, UvcFormatKind::Mjpeg);
        assert_eq!(first.pts, Some(0));
        assert!(!first.fid);
        assert_eq!(session.frame(), FRAME_A);
        assert_eq!(inspect_jpeg(session.frame()).unwrap().width, 64);
        assert_eq!(session.frame_info(), Some(first));

        let mut second = None;
        for _ in 0..16 {
            if let Some(info) = session.poll().unwrap() {
                second = Some(info);
                break;
            }
        }
        let second = second.expect("second preview frame");
        assert_eq!(second.sequence, 2);
        assert_eq!(second.bytes, FRAME_B.len());
        assert_eq!(second.pts, Some(67));
        assert!(second.fid);
        assert_eq!(session.frame(), FRAME_B);
        assert_eq!(session.frames_seen(), 2);
        let asm = session.controller().stats().assembler;
        assert_eq!(asm.frames_completed, 2);
        assert_eq!(asm.frames_dropped, 0);
        assert!(asm.payloads > 2);

        // Stop releases the interface and clears the preview.
        session.stop().unwrap();
        assert!(!session.is_previewing());
        assert_eq!(session.controller().state(), LinkState::Idle);
        assert!(!session.controller().transport().is_streaming());
        assert_eq!(session.controller().transport().alt(), 0);
        assert!(session.frame().is_empty());
        assert_eq!(session.frame_info(), None);
        assert_eq!(session.controller().stats().stop_count, 1);
        // Idempotent stop and no transport traffic while off.
        let payload_calls = session.controller().transport().payload_calls();
        let set_calls = session.controller().transport().set_interface_calls();
        session.stop().unwrap();
        assert_eq!(session.poll().unwrap(), None);
        assert_eq!(session.controller().transport().payload_calls(), payload_calls);
        assert_eq!(session.controller().transport().set_interface_calls(), set_calls);
        assert_eq!(session.controller().stats().stop_count, 1);
    }

    #[test]
    fn preview_restart_after_stop_negotiates_again() {
        let mut buf = vec![0u8; 64 * 1024];
        let mut session = VideoPreviewSession::new(virtual_camera(&mut buf));
        session.start(config_64()).unwrap();
        session.stop().unwrap();
        let selected = session.start(config_64()).unwrap();
        assert_eq!(selected.frame_index, 1);
        assert_eq!(session.controller().stats().start_count, 2);
        assert_eq!(session.controller().stats().stop_count, 1);
        let mut got = None;
        for _ in 0..16 {
            if let Some(info) = session.poll().unwrap() {
                got = Some(info);
                break;
            }
        }
        assert!(got.is_some());
        session.stop().unwrap();
    }

    #[test]
    fn buffer_too_small_is_rejected_without_starting_the_transport() {
        let mut tiny = vec![0u8; 1024];
        let mut session = VideoPreviewSession::new(virtual_camera(&mut tiny));
        assert_eq!(
            session.start(config_64()).unwrap_err(),
            CaptureError::BufferTooSmall
        );
        assert!(!session.is_previewing());
        assert_eq!(session.controller().state(), LinkState::Idle);
        assert_eq!(session.controller().transport().control_calls(), 0);
        assert_eq!(session.controller().stats().control_transfers, 0);
    }

    #[test]
    fn mega_frame_request_selects_320x240_and_validates_jpeg_size() {
        // 320x240 frame cannot pass JPEG validation because the recorded
        // fixtures are 64x48: the virtual camera would reject every frame as
        // mis-sized, proving dimension checking. Use a frame buffer big enough
        // for the 320x240 descriptor (153600 bytes).
        let mut buf = vec![0u8; 160 * 1024];
        let mut camera = virtual_camera(&mut buf);
        let selected = camera.start_preview(VideoConfig::PREVIEW).unwrap();
        assert_eq!((selected.width, selected.height), (320, 240));
        assert_eq!(selected.frame_index, 2);
        // Feed all payloads of the first (64x48) recorded frame; the camera
        // must reject it as mis-sized and not expose it.
        let mut saw_bad = 0u64;
        for _ in 0..32 {
            match camera.poll_frame().unwrap() {
                Some(info) => panic!("unexpected frame accepted: {info:?}"),
                None => {
                    saw_bad = camera.stats().bad_frames;
                    if saw_bad > 0 {
                        break;
                    }
                }
            }
        }
        assert!(saw_bad > 0, "mis-sized JPEG was not rejected");
        assert_eq!(camera.frame_info(), None);
        assert!(camera.frame().is_empty());
        camera.stop_preview().unwrap();
    }

    #[test]
    fn transport_fault_stops_stream_and_drops_indicator() {
        let mut buf = vec![0u8; 64 * 1024];
        let mut camera = virtual_camera(&mut buf);
        camera.transport_mut().inject_fault_after(1);
        let mut session = VideoPreviewSession::new(camera);
        session.start(config_64()).unwrap();
        // One payload is delivered, the next read fails.
        let mut error = None;
        for _ in 0..8 {
            match session.poll() {
                Ok(_) => {}
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        assert_eq!(error, Some(CaptureError::Transport));
        assert!(!session.is_previewing());
        // The session already called stop_preview on the failed poll, which
        // released the interface and returned the driver to Idle.
        assert_eq!(session.controller().state(), LinkState::Idle);
        assert!(!session.controller().transport().is_streaming());
        assert_eq!(session.controller().transport().alt(), 0);
        let stats = session.controller().stats();
        assert_eq!(stats.stop_count, 1);
        session.stop().unwrap();
        assert_eq!(session.controller().state(), LinkState::Idle);
    }

    #[test]
    fn malformed_payload_headers_are_counted_and_skipped() {
        // Wrap the virtual transport and corrupt every 2nd payload header.
        struct Corrupting {
            inner: VirtualUvcTransport,
            calls: u32,
        }
        impl UvcTransport for Corrupting {
            fn control_in(&mut self, s: SetupPacket, d: &mut [u8]) -> Result<usize, CaptureError> {
                self.inner.control_in(s, d)
            }
            fn control_out(&mut self, s: SetupPacket, d: &[u8]) -> Result<(), CaptureError> {
                self.inner.control_out(s, d)
            }
            fn set_interface(&mut self, i: u8, a: u8) -> Result<(), CaptureError> {
                self.inner.set_interface(i, a)
            }
            fn read_payload(&mut self, out: &mut [u8]) -> Result<usize, CaptureError> {
                self.calls += 1;
                let n = self.inner.read_payload(out)?;
                if n >= 2 && self.calls % 2 == 0 {
                    out[0] = 1; // invalid header length
                }
                Ok(n)
            }
        }
        let topology = parse_descriptors(DESCRIPTORS).unwrap();
        let transport = Corrupting {
            inner: VirtualUvcTransport::new(&FRAMES, 64, 48),
            calls: 0,
        };
        let mut buf = vec![0u8; 64 * 1024];
        let camera = UvcCamera::new(
            transport,
            topology,
            &mut buf,
            SourceKind::Virtual,
            Verification::TransportVerified,
            "corrupting wrapper",
        );
        let mut session = VideoPreviewSession::new(camera);
        session.start(config_64()).unwrap();
        // Every frame loses its second payload, so frames are dropped as
        // truncated (FID flip) and never surface.
        for _ in 0..12 {
            let _ = session.poll().unwrap();
        }
        assert!(session.controller().stats().payload_errors >= 2);
        assert_eq!(session.frame_info(), None);
        session.stop().unwrap();
    }
}
