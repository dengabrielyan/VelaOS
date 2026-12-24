//! USB Video Class (UVC 1.1) wire formats: configuration descriptor parsing,
//! format/frame selection, Probe/Commit control parameters and request
//! construction for the USB transport.
//!
//! The parser is bounds-checked, allocates nothing and is driven by real
//! descriptor bytes (the recorded fixture in `testdata/uvc_descriptors.bin`).

use crate::state::CaptureError;

/// USB standard descriptor types used here.
pub const USB_DESC_CONFIGURATION: u8 = 0x02;
/// Interface descriptor.
pub const USB_DESC_INTERFACE: u8 = 0x04;
/// Endpoint descriptor.
pub const USB_DESC_ENDPOINT: u8 = 0x05;
/// Class-specific interface descriptor.
pub const USB_DESC_CS_INTERFACE: u8 = 0x24;

/// Video class code.
pub const USB_CLASS_VIDEO: u8 = 0x0E;
/// VideoControl interface subclass.
pub const USB_SUBCLASS_VIDEO_CONTROL: u8 = 0x01;
/// VideoStreaming interface subclass.
pub const USB_SUBCLASS_VIDEO_STREAMING: u8 = 0x02;
/// Video Interface Collection (IAD function class).
pub const USB_SUBCLASS_VIDEO_INTERFACE_COLLECTION: u8 = 0x03;

/// VC class-specific descriptor subtypes (UVC 1.1, table 3-4).
pub const UVC_VC_HEADER: u8 = 0x01;
/// Input terminal (camera terminals use terminal type [`ITT_CAMERA`]).
pub const UVC_VC_INPUT_TERMINAL: u8 = 0x02;
/// Output terminal.
pub const UVC_VC_OUTPUT_TERMINAL: u8 = 0x03;
/// Processing unit.
pub const UVC_VC_PROCESSING_UNIT: u8 = 0x05;
/// VS class-specific descriptor subtypes.
pub const UVC_VS_INPUT_HEADER: u8 = 0x01;
/// Uncompressed format descriptor.
pub const UVC_VS_FORMAT_UNCOMPRESSED: u8 = 0x04;
/// Uncompressed frame descriptor.
pub const UVC_VS_FRAME_UNCOMPRESSED: u8 = 0x05;
/// MJPEG format descriptor.
pub const UVC_VS_FORMAT_MJPEG: u8 = 0x06;
/// MJPEG frame descriptor.
pub const UVC_VS_FRAME_MJPEG: u8 = 0x07;

/// Input Terminal Type: camera sensor.
pub const ITT_CAMERA: u16 = 0x0201;
/// Terminal type: streaming output.
pub const TT_STREAMING: u16 = 0x0101;

/// Maximum number of format descriptors kept in [`UvcTopology`].
pub const MAX_FORMATS: usize = 4;
/// Maximum number of frame descriptors kept per format.
pub const MAX_FRAMES_PER_FORMAT: usize = 8;
/// Maximum number of discrete frame intervals kept per frame.
pub const MAX_FRAME_INTERVALS: usize = 4;

/// Length of the UVC 1.1 Probe/Commit control payload.
pub const PROBE_LEN: usize = 34;

const YUY2_GUID: [u8; 16] = [
    0x59, 0x55, 0x59, 0x32, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// Pixel format family.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum UvcFormatKind {
    /// Uncompressed format other than YUY2 (recorded, not selected here).
    #[default]
    Other,
    /// Motion-JPEG (`MJPG`).
    Mjpeg,
    /// Packed 4:2:2 `YUY2`.
    Yuy2,
}

impl UvcFormatKind {
    /// Stable ASCII label.
    pub const fn as_str(self) -> &'static str {
        match self {
            UvcFormatKind::Mjpeg => "MJPEG",
            UvcFormatKind::Yuy2 => "YUY2",
            UvcFormatKind::Other => "UNCOMPRESSED",
        }
    }

    /// Whether frame bytes can be previewed directly.
    pub const fn previewable(self) -> bool {
        matches!(self, UvcFormatKind::Mjpeg | UvcFormatKind::Yuy2)
    }
}

/// USB endpoint transfer type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum EndpointTransfer {
    /// Control transfer (0).
    #[default]
    Control,
    /// Isochronous transfer (1).
    Isochronous,
    /// Bulk transfer (2).
    Bulk,
    /// Interrupt transfer (3).
    Interrupt,
}

impl EndpointTransfer {
    /// Stable ASCII label.
    pub const fn as_str(self) -> &'static str {
        match self {
            EndpointTransfer::Control => "control",
            EndpointTransfer::Isochronous => "iso",
            EndpointTransfer::Bulk => "bulk",
            EndpointTransfer::Interrupt => "interrupt",
        }
    }
}

/// Parsed streaming/control endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StreamEndpoint {
    /// `bEndpointAddress` (bit 7 set = IN).
    pub address: u8,
    /// Transfer type from `bmAttributes & 3`.
    pub transfer: EndpointTransfer,
    /// Raw `wMaxPacketSize` (size in bits 0..10, multiplier in bits 11..12).
    pub max_packet_size: u16,
    /// `bInterval`.
    pub interval: u8,
}

impl StreamEndpoint {
    /// Bytes this endpoint can move in one (micro)frame: packet size times
    /// the high-bandwidth multiplier (1 + bits 12..11).
    pub const fn max_transfer_bytes(&self) -> u32 {
        let size = (self.max_packet_size & 0x07FF) as u32;
        let mult = 1 + ((self.max_packet_size >> 11) & 0x03) as u32;
        size * mult
    }
}

/// One frame size/rate descriptor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameDescriptor {
    /// `bFrameIndex`.
    pub index: u8,
    /// Width in pixels.
    pub width: u16,
    /// Height in pixels.
    pub height: u16,
    /// `dwMaxVideoFrameBufferSize` (bytes).
    pub max_frame_bytes: u32,
    /// `dwDefaultFrameInterval` in 100 ns units.
    pub default_interval_100ns: u32,
    /// Shortest accepted interval in 100 ns units.
    pub min_interval_100ns: u32,
    /// Longest accepted interval in 100 ns units.
    pub max_interval_100ns: u32,
    /// `bFrameIntervalType`: 0 = continuous, 1.. = discrete count.
    pub interval_type: u8,
    /// Step for continuous intervals (100 ns units), 0 for discrete.
    pub interval_step_100ns: u32,
    /// Discrete intervals stored (at most [`MAX_FRAME_INTERVALS`]).
    pub intervals: [u32; MAX_FRAME_INTERVALS],
    /// Declared discrete interval count (may exceed stored).
    pub interval_count: u16,
}

impl FrameDescriptor {
    const EMPTY: FrameDescriptor = FrameDescriptor {
        index: 0,
        width: 0,
        height: 0,
        max_frame_bytes: 0,
        default_interval_100ns: 0,
        min_interval_100ns: 0,
        max_interval_100ns: 0,
        interval_type: 0,
        interval_step_100ns: 0,
        intervals: [0; MAX_FRAME_INTERVALS],
        interval_count: 0,
    };

    /// Pick the frame interval closest to `target_100ns`, bounded by the
    /// descriptor's continuous range or discrete list.
    pub fn best_interval(&self, target_100ns: u32) -> u32 {
        if self.interval_type == 0 {
            let lo = self.min_interval_100ns;
            let hi = self.max_interval_100ns.max(lo);
            let step = self.interval_step_100ns.max(1);
            let clamped = target_100ns.clamp(lo, hi);
            if step > 1 && clamped > lo {
                let steps = (clamped - lo + step / 2) / step;
                let value = lo.saturating_add(steps.saturating_mul(step));
                return value.clamp(lo, hi);
            }
            return clamped;
        }
        let stored = (self.interval_count as usize).min(MAX_FRAME_INTERVALS);
        let mut best = self.default_interval_100ns;
        let mut best_diff = u32::MAX;
        for &candidate in &self.intervals[..stored] {
            if candidate == 0 {
                continue;
            }
            let diff = candidate.abs_diff(target_100ns);
            if diff < best_diff {
                best_diff = diff;
                best = candidate;
            }
        }
        best
    }
}

/// One format descriptor with its frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FormatDescriptor {
    /// `bFormatIndex`.
    pub index: u8,
    /// Pixel format family.
    pub kind: UvcFormatKind,
    /// `bDefaultFrameIndex`.
    pub default_frame_index: u8,
    /// Declared number of frame descriptors.
    pub frame_count: u8,
    /// Number of frames stored in `frames`.
    pub frames_stored: u8,
    /// Bits per pixel for uncompressed formats.
    pub bits_per_pixel: u8,
    /// Stored frame descriptors.
    pub frames: [FrameDescriptor; MAX_FRAMES_PER_FORMAT],
}

impl FormatDescriptor {
    const EMPTY: FormatDescriptor = FormatDescriptor {
        index: 0,
        kind: UvcFormatKind::Other,
        default_frame_index: 0,
        frame_count: 0,
        frames_stored: 0,
        bits_per_pixel: 0,
        frames: [FrameDescriptor::EMPTY; MAX_FRAMES_PER_FORMAT],
    };
}

/// Everything the UVC class driver learns from one configuration descriptor.
#[derive(Clone, Debug)]
pub struct UvcTopology {
    /// A VideoControl interface was found.
    pub found_video_control: bool,
    /// A VideoStreaming interface with a streaming endpoint was found.
    pub found_streaming: bool,
    /// An Interface Association Descriptor announced a video function.
    pub iad_seen: bool,
    /// `bcdUVC` from the VC header.
    pub uvc_version: u16,
    /// `wTotalLength` declared by the VC header.
    pub vc_class_length: u16,
    /// VideoControl interface number.
    pub vc_interface: Option<u8>,
    /// VideoStreaming interface number.
    pub vs_interface: Option<u8>,
    /// Alternate setting carrying the streaming endpoint.
    pub vs_streaming_alt: u8,
    /// Camera terminal entity ID (`ITT_CAMERA`).
    pub camera_terminal_id: Option<u8>,
    /// Camera terminal type (0x0201 when present).
    pub camera_terminal_type: u16,
    /// Processing unit entity ID.
    pub processing_unit_id: Option<u8>,
    /// Streaming output terminal link declared by the VS input header.
    pub streaming_terminal_link: u8,
    /// Declared VS total length from the VS input header.
    pub vs_total_length: u16,
    /// Declared number of formats in the VS input header.
    pub format_count_declared: u8,
    /// Number of format descriptors stored.
    pub format_count: u8,
    /// Stored formats.
    pub formats: [FormatDescriptor; MAX_FORMATS],
    /// Interrupt IN endpoint of the VideoControl interface.
    pub control_endpoint: Option<StreamEndpoint>,
    /// Isochronous or bulk IN endpoint of the VideoStreaming interface.
    pub streaming_endpoint: Option<StreamEndpoint>,
}

impl UvcTopology {
    const fn empty() -> Self {
        Self {
            found_video_control: false,
            found_streaming: false,
            iad_seen: false,
            uvc_version: 0,
            vc_class_length: 0,
            vc_interface: None,
            vs_interface: None,
            vs_streaming_alt: 0,
            camera_terminal_id: None,
            camera_terminal_type: 0,
            processing_unit_id: None,
            streaming_terminal_link: 0,
            vs_total_length: 0,
            format_count_declared: 0,
            format_count: 0,
            formats: [FormatDescriptor::EMPTY; MAX_FORMATS],
            control_endpoint: None,
            streaming_endpoint: None,
        }
    }

    /// All stored formats as a slice.
    pub fn format_slice(&self) -> &[FormatDescriptor] {
        &self.formats[..(self.format_count as usize).min(MAX_FORMATS)]
    }

    /// Select the best MJPEG/YUY2 format and frame for `config`.
    pub fn select(&self, config: VideoConfig) -> Result<SelectedFormat, CaptureError> {
        let endpoint = self.streaming_endpoint.ok_or(CaptureError::NotAvailable)?;
        if !self.found_video_control || !self.found_streaming {
            return Err(CaptureError::NotAvailable);
        }
        let mut best: Option<&FormatDescriptor> = None;
        // Preference order: requested codec first, then the other previewable
        // codec. Non-previewable uncompressed formats are never selected.
        let first = if config.prefer_mjpeg {
            UvcFormatKind::Mjpeg
        } else {
            UvcFormatKind::Yuy2
        };
        let second = if config.prefer_mjpeg {
            UvcFormatKind::Yuy2
        } else {
            UvcFormatKind::Mjpeg
        };
        for kind in [first, second] {
            best = self
                .format_slice()
                .iter()
                .find(|f| f.kind == kind && f.frames_stored > 0);
            if best.is_some() {
                break;
            }
        }
        let format = best.ok_or(CaptureError::Unsupported)?;
        let frames = &format.frames[..(format.frames_stored as usize).min(MAX_FRAMES_PER_FORMAT)];
        let frame = pick_frame(frames, format.default_frame_index, config)?;
        let target_interval = if config.target_fps > 0 {
            10_000_000u32 / config.target_fps as u32
        } else {
            frame.default_interval_100ns
        };
        let interval = frame.best_interval(target_interval);
        Ok(SelectedFormat {
            format_index: format.index,
            frame_index: frame.index,
            kind: format.kind,
            width: frame.width,
            height: frame.height,
            max_frame_bytes: frame.max_frame_bytes,
            interval_100ns: interval,
            max_payload_bytes: endpoint.max_transfer_bytes(),
            format: *format,
            frame,
            endpoint,
        })
    }
}

fn pick_frame(
    frames: &[FrameDescriptor],
    default_index: u8,
    config: VideoConfig,
) -> Result<FrameDescriptor, CaptureError> {
    if frames.is_empty() {
        return Err(CaptureError::Unsupported);
    }
    if config.width == 0 || config.height == 0 {
        return frames
            .iter()
            .find(|f| f.index == default_index)
            .or_else(|| frames.first())
            .copied()
            .ok_or(CaptureError::Unsupported);
    }
    // Exact match wins; otherwise the nearest resolution (weighted so width
    // mismatches dominate, then the smaller frame).
    let exact = frames
        .iter()
        .find(|f| f.width == config.width && f.height == config.height);
    if let Some(frame) = exact {
        return Ok(*frame);
    }
    let mut best = frames[0];
    let mut best_score = u32::MAX;
    for frame in frames {
        let dw = frame.width.abs_diff(config.width) as u32;
        let dh = frame.height.abs_diff(config.height) as u32;
        let score = dw * 4096 + dh * 16 + ((frame.width as u32) * (frame.height as u32) >> 16);
        if score < best_score {
            best_score = score;
            best = *frame;
        }
    }
    Ok(best)
}

/// Preview request: desired frame size and codec preference.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VideoConfig {
    /// Desired width (0 = device default frame).
    pub width: u16,
    /// Desired height (0 = device default frame).
    pub height: u16,
    /// Prefer MJPEG over YUY2 when both exist.
    pub prefer_mjpeg: bool,
    /// Desired frame rate (0 = device default interval).
    pub target_fps: u16,
}

impl VideoConfig {
    /// Default desktop preview request (nearest available frame is chosen).
    pub const PREVIEW: VideoConfig = VideoConfig {
        width: 320,
        height: 240,
        prefer_mjpeg: true,
        target_fps: 15,
    };
}

/// A format/frame/interval chosen from a [`UvcTopology`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SelectedFormat {
    /// Format index for Probe/Commit.
    pub format_index: u8,
    /// Frame index for Probe/Commit.
    pub frame_index: u8,
    /// Codec.
    pub kind: UvcFormatKind,
    /// Frame width.
    pub width: u16,
    /// Frame height.
    pub height: u16,
    /// Maximum frame buffer size in bytes.
    pub max_frame_bytes: u32,
    /// Negotiated/default frame interval in 100 ns units.
    pub interval_100ns: u32,
    /// Payload bytes per USB (micro)frame.
    pub max_payload_bytes: u32,
    /// Format descriptor.
    pub format: FormatDescriptor,
    /// Frame descriptor.
    pub frame: FrameDescriptor,
    /// Streaming endpoint.
    pub endpoint: StreamEndpoint,
}

fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn parse_endpoint(d: &[u8]) -> StreamEndpoint {
    let attrs = d[3];
    StreamEndpoint {
        address: d[2],
        transfer: match attrs & 0x03 {
            0 => EndpointTransfer::Control,
            1 => EndpointTransfer::Isochronous,
            2 => EndpointTransfer::Bulk,
            _ => EndpointTransfer::Interrupt,
        },
        max_packet_size: le16(d, 4),
        interval: d[6],
    }
}

fn parse_frame_descriptor(d: &[u8]) -> Result<FrameDescriptor, CaptureError> {
    if d.len() < 26 {
        return Err(CaptureError::InvalidDescriptor);
    }
    let mut frame = FrameDescriptor::EMPTY;
    frame.index = d[3];
    frame.width = le16(d, 5);
    frame.height = le16(d, 7);
    frame.max_frame_bytes = le32(d, 17);
    frame.default_interval_100ns = le32(d, 21);
    frame.interval_type = d[25];
    if frame.width == 0 || frame.height == 0 {
        return Err(CaptureError::InvalidDescriptor);
    }
    if frame.interval_type == 0 {
        if d.len() < 38 {
            return Err(CaptureError::InvalidDescriptor);
        }
        frame.min_interval_100ns = le32(d, 26);
        frame.max_interval_100ns = le32(d, 30);
        frame.interval_step_100ns = le32(d, 34);
        if frame.min_interval_100ns == 0 || frame.max_interval_100ns < frame.min_interval_100ns {
            return Err(CaptureError::InvalidDescriptor);
        }
        frame.intervals[0] = frame.min_interval_100ns;
        frame.interval_count = 1;
    } else {
        let count = frame.interval_type as usize;
        let needed = 26 + count * 4;
        if d.len() < needed {
            return Err(CaptureError::InvalidDescriptor);
        }
        frame.interval_count = count as u16;
        let stored = count.min(MAX_FRAME_INTERVALS);
        let mut min = u32::MAX;
        let mut max = 0u32;
        for i in 0..stored {
            let value = le32(d, 26 + i * 4);
            if value == 0 {
                return Err(CaptureError::InvalidDescriptor);
            }
            frame.intervals[i] = value;
            min = min.min(value);
            max = max.max(value);
        }
        frame.min_interval_100ns = min;
        frame.max_interval_100ns = max;
    }
    Ok(frame)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IfaceContext {
    None,
    VideoControl,
    VideoStreaming,
}

/// Parse one USB configuration descriptor set and extract its UVC topology.
///
/// Unknown standard/class descriptors are skipped by their `bLength`.
pub fn parse_descriptors(data: &[u8]) -> Result<UvcTopology, CaptureError> {
    if data.len() < 9 || data[0] < 9 || data[1] != USB_DESC_CONFIGURATION {
        return Err(CaptureError::InvalidDescriptor);
    }
    let declared = le16(data, 2) as usize;
    let total = if declared == 0 { data.len() } else { declared };
    if total < data[0] as usize || total > data.len() {
        return Err(CaptureError::Truncated);
    }
    let mut topology = UvcTopology::empty();
    let mut context = IfaceContext::None;
    let mut current_vs_interface = 0u8;
    let mut current_vs_alt = 0u8;
    let mut current_format: Option<usize> = None;
    let mut off = 0usize;
    while off < total {
        if off + 2 > total {
            return Err(CaptureError::Truncated);
        }
        let len = data[off] as usize;
        if len < 2 {
            return Err(CaptureError::InvalidDescriptor);
        }
        if off + len > total {
            return Err(CaptureError::Truncated);
        }
        let dtype = data[off + 1];
        let d = &data[off..off + len];
        match dtype {
            USB_DESC_INTERFACE => {
                if len < 9 {
                    return Err(CaptureError::InvalidDescriptor);
                }
                let class = d[5];
                let subclass = d[6];
                if class == USB_CLASS_VIDEO {
                    match subclass {
                        USB_SUBCLASS_VIDEO_CONTROL => {
                            context = IfaceContext::VideoControl;
                            if topology.vc_interface.is_none() || d[3] == 0 {
                                topology.vc_interface = Some(d[2]);
                                topology.found_video_control = true;
                            }
                        }
                        USB_SUBCLASS_VIDEO_STREAMING => {
                            context = IfaceContext::VideoStreaming;
                            current_vs_interface = d[2];
                            current_vs_alt = d[3];
                            current_format = None;
                            if d[3] == 0 && topology.vs_interface.is_none() {
                                topology.vs_interface = Some(d[2]);
                            }
                        }
                        USB_SUBCLASS_VIDEO_INTERFACE_COLLECTION => {
                            context = IfaceContext::None;
                        }
                        _ => context = IfaceContext::None,
                    }
                } else {
                    context = IfaceContext::None;
                    // An IAD (type 0x0B) is not an interface; keep the flag
                    // from the earlier descriptor. Video functions may also be
                    // exposed through class 0x0E interfaces only.
                }
            }
            USB_DESC_ENDPOINT => {
                if len < 7 {
                    return Err(CaptureError::InvalidDescriptor);
                }
                let endpoint = parse_endpoint(d);
                match context {
                    IfaceContext::VideoStreaming => {
                        let is_in = endpoint.address & 0x80 != 0;
                        if is_in
                            && matches!(
                                endpoint.transfer,
                                EndpointTransfer::Isochronous | EndpointTransfer::Bulk
                            )
                        {
                            topology.vs_interface = Some(current_vs_interface);
                            topology.vs_streaming_alt = current_vs_alt;
                            topology.streaming_endpoint = Some(endpoint);
                            topology.found_streaming = true;
                        }
                    }
                    IfaceContext::VideoControl => {
                        if endpoint.transfer == EndpointTransfer::Interrupt {
                            topology.control_endpoint = Some(endpoint);
                        }
                    }
                    IfaceContext::None => {}
                }
            }
            USB_DESC_CS_INTERFACE => {
                if len < 3 {
                    return Err(CaptureError::InvalidDescriptor);
                }
                let subtype = d[2];
                match context {
                    IfaceContext::VideoControl => match subtype {
                        UVC_VC_HEADER => {
                            if len < 12 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            topology.uvc_version = le16(d, 3);
                            topology.vc_class_length = le16(d, 5);
                        }
                        UVC_VC_INPUT_TERMINAL => {
                            if len < 8 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            let terminal_type = le16(d, 4);
                            if terminal_type == ITT_CAMERA {
                                topology.camera_terminal_id = Some(d[3]);
                                topology.camera_terminal_type = terminal_type;
                            }
                        }
                        UVC_VC_PROCESSING_UNIT => {
                            if len < 5 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            if topology.processing_unit_id.is_none() {
                                topology.processing_unit_id = Some(d[3]);
                            }
                        }
                        _ => {}
                    },
                    IfaceContext::VideoStreaming => match subtype {
                        UVC_VS_INPUT_HEADER => {
                            if len < 13 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            topology.format_count_declared = d[3];
                            topology.vs_total_length = le16(d, 4);
                            topology.streaming_terminal_link = d[8];
                            current_format = None;
                        }
                        UVC_VS_FORMAT_MJPEG => {
                            if len < 11 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            if (topology.format_count as usize) < MAX_FORMATS {
                                let slot = topology.format_count as usize;
                                let mut format = FormatDescriptor::EMPTY;
                                format.index = d[3];
                                format.kind = UvcFormatKind::Mjpeg;
                                format.frame_count = d[4];
                                format.default_frame_index = d[6];
                                topology.formats[slot] = format;
                                current_format = Some(slot);
                            } else {
                                current_format = None;
                            }
                            topology.format_count = topology.format_count.saturating_add(1);
                        }
                        UVC_VS_FORMAT_UNCOMPRESSED => {
                            if len < 27 {
                                return Err(CaptureError::InvalidDescriptor);
                            }
                            let mut format = FormatDescriptor::EMPTY;
                            format.index = d[3];
                            format.frame_count = d[4];
                            format.bits_per_pixel = d[21];
                            format.default_frame_index = d[22];
                            format.kind = if d[5..21] == YUY2_GUID {
                                UvcFormatKind::Yuy2
                            } else {
                                UvcFormatKind::Other
                            };
                            if (topology.format_count as usize) < MAX_FORMATS {
                                let slot = topology.format_count as usize;
                                topology.formats[slot] = format;
                                current_format = Some(slot);
                            } else {
                                current_format = None;
                            }
                            topology.format_count = topology.format_count.saturating_add(1);
                        }
                        UVC_VS_FRAME_MJPEG | UVC_VS_FRAME_UNCOMPRESSED => {
                            let frame = parse_frame_descriptor(d)?;
                            if let Some(slot) = current_format {
                                let format = &mut topology.formats[slot];
                                let stored = format.frames_stored as usize;
                                if stored < MAX_FRAMES_PER_FORMAT {
                                    format.frames[stored] = frame;
                                    format.frames_stored += 1;
                                }
                            }
                        }
                        _ => {}
                    },
                    IfaceContext::None => {}
                }
            }
            0x0B => {
                // Interface Association Descriptor.
                if len >= 8 && d[4] == USB_CLASS_VIDEO {
                    topology.iad_seen = true;
                }
            }
            _ => {}
        }
        off += len;
    }
    // Keep `format_count` as the number of stored formats so `format_slice`
    // stays consistent when a device offers more than MAX_FORMATS.
    topology.format_count = topology.format_count.min(MAX_FORMATS as u8);
    Ok(topology)
}

/// UVC class requests (bRequest values).
pub const UVC_SET_CUR: u8 = 0x01;
/// Get current value.
pub const UVC_GET_CUR: u8 = 0x81;
/// Get default value.
pub const UVC_GET_DEF: u8 = 0x87;
/// VideoStreaming Probe control selector.
pub const UVC_VS_PROBE_CONTROL: u8 = 0x01;
/// VideoStreaming Commit control selector.
pub const UVC_VS_COMMIT_CONTROL: u8 = 0x02;

/// Standard 8-byte USB setup packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SetupPacket {
    /// `bmRequestType`.
    pub request_type: u8,
    /// `bRequest`.
    pub request: u8,
    /// `wValue`.
    pub value: u16,
    /// `wIndex`.
    pub index: u16,
    /// `wLength`.
    pub length: u16,
}

impl SetupPacket {
    /// Construct a setup packet.
    pub const fn new(request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Self {
        Self {
            request_type,
            request,
            value,
            index,
            length,
        }
    }

    /// Little-endian wire bytes (`bmRequestType, bRequest, wValue, wIndex,
    /// wLength`).
    pub fn to_bytes(&self) -> [u8; 8] {
        let v = self.value.to_le_bytes();
        let i = self.index.to_le_bytes();
        let l = self.length.to_le_bytes();
        [
            self.request_type,
            self.request,
            v[0],
            v[1],
            i[0],
            i[1],
            l[0],
            l[1],
        ]
    }

    /// Decode wire bytes back into a setup packet.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        Some(Self {
            request_type: bytes[0],
            request: bytes[1],
            value: u16::from_le_bytes([bytes[2], bytes[3]]),
            index: u16::from_le_bytes([bytes[4], bytes[5]]),
            length: u16::from_le_bytes([bytes[6], bytes[7]]),
        })
    }
}

/// Interface request to send a request to the VideoStreaming interface
/// (`wIndex` = VS interface number, no entity ID).
pub fn vs_control_request(set: bool, selector: u8, vs_interface: u8) -> SetupPacket {
    SetupPacket::new(
        if set { 0x21 } else { 0xA1 },
        if set { UVC_SET_CUR } else { UVC_GET_CUR },
        (selector as u16) << 8,
        vs_interface as u16,
        PROBE_LEN as u16,
    )
}

/// `SET_CUR/GET_CUR` of the VideoStreaming Probe control.
pub fn probe_request(set: bool, vs_interface: u8) -> SetupPacket {
    vs_control_request(set, UVC_VS_PROBE_CONTROL, vs_interface)
}

/// `SET_CUR` of the VideoStreaming Commit control.
pub fn commit_request(vs_interface: u8) -> SetupPacket {
    vs_control_request(true, UVC_VS_COMMIT_CONTROL, vs_interface)
}

/// Class request addressed to an entity of the VideoControl interface:
/// `wValue` = control selector in the high byte; `wIndex` = entity ID in the
/// high byte and zero-based interface number in the low byte (UVC 1.1,
/// section 4.1.1).
pub fn entity_control_request(
    set: bool,
    vc_interface: u8,
    entity_id: u8,
    selector: u8,
    length: u16,
) -> SetupPacket {
    SetupPacket::new(
        if set { 0x21 } else { 0xA1 },
        if set { UVC_SET_CUR } else { UVC_GET_CUR },
        (selector as u16) << 8,
        ((entity_id as u16) << 8) | vc_interface as u16,
        length,
    )
}

/// 34-byte UVC 1.1 Probe/Commit payload.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProbeParams {
    /// `bmHint` (bit 0 = frame interval, bit 1 = key frame rate, ...).
    pub hint: u16,
    /// `bFormatIndex`.
    pub format_index: u8,
    /// `bFrameIndex`.
    pub frame_index: u8,
    /// `dwFrameInterval` in 100 ns units.
    pub frame_interval: u32,
    /// `wKeyFrameRate`.
    pub key_frame_rate: u16,
    /// `wPFrameRate`.
    pub p_frame_rate: u16,
    /// `wCompQuality`.
    pub comp_quality: u16,
    /// `wCompWindowSize`.
    pub comp_window_size: u16,
    /// `wDelay`.
    pub delay: u16,
    /// `dwMaxVideoFrameSize`.
    pub max_video_frame_size: u32,
    /// `dwMaxPayloadTransferSize` (bytes per USB payload transfer).
    pub max_payload_transfer_size: u32,
    /// `dwClockFrequency` (Hz).
    pub clock_frequency: u32,
    /// `bmFramingInfo`.
    pub framing_info: u8,
    /// `bPreferredVersion` (BCD byte, 0x10 = UVC 1.1).
    pub preferred_version: u8,
    /// `bMinVersion`.
    pub min_version: u8,
    /// `bMaxVersion`.
    pub max_version: u8,
}

impl ProbeParams {
    /// Defaults for a selected format/frame.
    pub fn for_selection(selected: &SelectedFormat) -> Self {
        Self {
            hint: 0x0001, // dwFrameInterval
            format_index: selected.format_index,
            frame_index: selected.frame_index,
            frame_interval: selected.interval_100ns,
            key_frame_rate: 0,
            p_frame_rate: 0,
            comp_quality: 0,
            comp_window_size: 0,
            delay: 0,
            max_video_frame_size: selected.max_frame_bytes,
            max_payload_transfer_size: selected.max_payload_bytes,
            clock_frequency: 48_000_000,
            framing_info: 0,
            preferred_version: 0x10,
            min_version: 0x00,
            max_version: 0x10,
        }
    }

    /// Encode to the 34-byte little-endian control payload.
    pub fn encode(&self) -> [u8; PROBE_LEN] {
        let mut out = [0u8; PROBE_LEN];
        out[0..2].copy_from_slice(&self.hint.to_le_bytes());
        out[2] = self.format_index;
        out[3] = self.frame_index;
        out[4..8].copy_from_slice(&self.frame_interval.to_le_bytes());
        out[8..10].copy_from_slice(&self.key_frame_rate.to_le_bytes());
        out[10..12].copy_from_slice(&self.p_frame_rate.to_le_bytes());
        out[12..14].copy_from_slice(&self.comp_quality.to_le_bytes());
        out[14..16].copy_from_slice(&self.comp_window_size.to_le_bytes());
        out[16..18].copy_from_slice(&self.delay.to_le_bytes());
        out[18..22].copy_from_slice(&self.max_video_frame_size.to_le_bytes());
        out[22..26].copy_from_slice(&self.max_payload_transfer_size.to_le_bytes());
        out[26..30].copy_from_slice(&self.clock_frequency.to_le_bytes());
        out[30] = self.framing_info;
        out[31] = self.preferred_version;
        out[32] = self.min_version;
        out[33] = self.max_version;
        out
    }

    /// Decode a 34-byte payload (trailing bytes ignored).
    pub fn decode(data: &[u8]) -> Result<Self, CaptureError> {
        if data.len() < PROBE_LEN {
            return Err(CaptureError::Truncated);
        }
        Ok(Self {
            hint: le16(data, 0),
            format_index: data[2],
            frame_index: data[3],
            frame_interval: le32(data, 4),
            key_frame_rate: le16(data, 8),
            p_frame_rate: le16(data, 10),
            comp_quality: le16(data, 12),
            comp_window_size: le16(data, 14),
            delay: le16(data, 16),
            max_video_frame_size: le32(data, 18),
            max_payload_transfer_size: le32(data, 22),
            clock_frequency: le32(data, 26),
            framing_info: data[30],
            preferred_version: data[31],
            min_version: data[32],
            max_version: data[33],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTORS: &[u8] = include_bytes!("../testdata/uvc_descriptors.bin");

    #[test]
    fn recorded_fixture_parses_into_full_uvc_topology() {
        // UVC 1.1 table 3-4: VC_HEADER class-specific subtype is 0x01.
        assert_eq!(UVC_VC_HEADER, 0x01);
        let t = parse_descriptors(DESCRIPTORS).unwrap();
        assert!(t.iad_seen);
        assert!(t.found_video_control);
        assert!(t.found_streaming);
        assert_eq!(t.uvc_version, 0x0110);
        assert_eq!(t.vc_class_length, 51);
        assert_eq!(t.vs_total_length, 167);
        assert_eq!(t.vc_interface, Some(0));
        assert_eq!(t.vs_interface, Some(1));
        assert_eq!(t.vs_streaming_alt, 1);
        assert_eq!(t.camera_terminal_id, Some(1));
        assert_eq!(t.camera_terminal_type, ITT_CAMERA);
        assert_eq!(t.processing_unit_id, Some(2));
        assert_eq!(t.streaming_terminal_link, 3);
        assert_eq!(t.format_count_declared, 2);
        assert_eq!(t.format_count, 2);
        let ctrl = t.control_endpoint.unwrap();
        assert_eq!(ctrl.address, 0x83);
        assert_eq!(ctrl.transfer, EndpointTransfer::Interrupt);
        let stream = t.streaming_endpoint.unwrap();
        assert_eq!(stream.address, 0x81);
        assert_eq!(stream.transfer, EndpointTransfer::Isochronous);
        assert_eq!(stream.max_transfer_bytes(), 1024);
        let f0 = t.formats[0];
        assert_eq!(f0.kind, UvcFormatKind::Mjpeg);
        assert_eq!(f0.index, 1);
        assert_eq!(f0.default_frame_index, 1);
        assert_eq!(f0.frames_stored, 2);
        assert_eq!((f0.frames[0].width, f0.frames[0].height), (64, 48));
        assert_eq!(f0.frames[0].default_interval_100ns, 666_666);
        assert_eq!(f0.frames[0].min_interval_100ns, 333_333);
        assert_eq!(f0.frames[0].max_interval_100ns, 1_000_000);
        assert_eq!(f0.frames[0].interval_step_100ns, 333_333);
        assert_eq!(f0.frames[0].max_frame_bytes, 6144);
        assert_eq!((f0.frames[1].width, f0.frames[1].height), (320, 240));
        let f1 = t.formats[1];
        assert_eq!(f1.kind, UvcFormatKind::Yuy2);
        assert_eq!(f1.index, 2);
        assert_eq!(f1.bits_per_pixel, 16);
        assert_eq!(f1.frames_stored, 1);
        assert_eq!((f1.frames[0].width, f1.frames[0].height), (64, 48));
    }

    #[test]
    fn selection_prefers_mjpeg_and_matches_resolution_and_fps() {
        let t = parse_descriptors(DESCRIPTORS).unwrap();
        let sel = t
            .select(VideoConfig {
                width: 64,
                height: 48,
                prefer_mjpeg: true,
                target_fps: 15,
            })
            .unwrap();
        assert_eq!(sel.kind, UvcFormatKind::Mjpeg);
        assert_eq!(sel.format_index, 1);
        assert_eq!(sel.frame_index, 1);
        assert_eq!((sel.width, sel.height), (64, 48));
        assert_eq!(sel.interval_100ns, 666_666);
        assert_eq!(sel.max_frame_bytes, 6144);
        assert_eq!(sel.endpoint.address, 0x81);

        let big = t.select(VideoConfig::PREVIEW).unwrap();
        assert_eq!(big.frame_index, 2);
        assert_eq!((big.width, big.height), (320, 240));
        assert_eq!(big.interval_100ns, 666_666);

        // A size that does not exist picks the nearest one.
        let near = t
            .select(VideoConfig {
                width: 100,
                height: 60,
                prefer_mjpeg: true,
                target_fps: 30,
            })
            .unwrap();
        assert_eq!((near.width, near.height), (64, 48));
        assert_eq!(near.interval_100ns, 333_333);

        // YUY2 preference selects the uncompressed format.
        let yuy = t
            .select(VideoConfig {
                width: 64,
                height: 48,
                prefer_mjpeg: false,
                target_fps: 15,
            })
            .unwrap();
        assert_eq!(yuy.kind, UvcFormatKind::Yuy2);
        assert_eq!(yuy.format_index, 2);
        assert_eq!(yuy.max_frame_bytes, 6144);
    }

    #[test]
    fn continuous_interval_rounding_and_zero_request() {
        let t = parse_descriptors(DESCRIPTORS).unwrap();
        let sel = t
            .select(VideoConfig {
                width: 64,
                height: 48,
                prefer_mjpeg: true,
                target_fps: 12,
            })
            .unwrap();
        // 10_000_000 / 12 = 833333 -> nearest step from 333333 with step
        // 333333 is 999999.
        assert_eq!(sel.interval_100ns, 999_999);
        let def = t
            .select(VideoConfig {
                width: 0,
                height: 0,
                prefer_mjpeg: true,
                target_fps: 0,
            })
            .unwrap();
        assert_eq!(def.frame_index, 1);
        assert_eq!(def.interval_100ns, 666_666);
    }

    #[test]
    fn parser_rejects_malformed_descriptors_without_panicking() {
        assert_eq!(parse_descriptors(&[]).unwrap_err(), CaptureError::InvalidDescriptor);
        assert_eq!(
            parse_descriptors(&[9, 2, 20, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            CaptureError::Truncated
        );
        let mut bad_len = DESCRIPTORS.to_vec();
        bad_len[17] = 0; // first interface bLength = 0
        assert_eq!(parse_descriptors(&bad_len).unwrap_err(), CaptureError::InvalidDescriptor);
        let mut short = DESCRIPTORS[..100].to_vec();
        short[2] = 0; // declared length = 0 -> use len, but descriptor runs out
        short.truncate(100);
        assert!(parse_descriptors(&short).is_err());
        // Every truncation that keeps the config header must fail cleanly.
        for cut in 9..DESCRIPTORS.len() {
            assert!(parse_descriptors(&DESCRIPTORS[..cut]).is_err(), "cut={cut}");
        }
    }

    #[test]
    fn non_video_configuration_is_reported_as_absent() {
        // Minimal configuration with one vendor-specific interface.
        let data = [
            9, 2, 18, 0, 1, 1, 0, 0x80, 50, // config
            9, 4, 0, 0, 0, 0xFF, 0, 0, 0, // vendor interface
        ];
        let t = parse_descriptors(&data).unwrap();
        assert!(!t.found_video_control);
        assert!(!t.found_streaming);
        assert_eq!(
            t.select(VideoConfig::PREVIEW).unwrap_err(),
            CaptureError::NotAvailable
        );
    }

    #[test]
    fn probe_params_roundtrip_and_setup_packets() {
        let t = parse_descriptors(DESCRIPTORS).unwrap();
        let sel = t.select(VideoConfig::PREVIEW).unwrap();
        let params = ProbeParams::for_selection(&sel);
        let bytes = params.encode();
        assert_eq!(bytes.len(), PROBE_LEN);
        assert_eq!(bytes[2], 1);
        assert_eq!(bytes[3], 2);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 666_666);
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into().unwrap()), 320 * 240 * 2);
        assert_eq!(u32::from_le_bytes(bytes[22..26].try_into().unwrap()), 1024);
        assert_eq!(bytes[30], 0);
        assert_eq!(bytes[31], 0x10);
        assert_eq!(bytes[32], 0x00);
        assert_eq!(bytes[33], 0x10);
        let decoded = ProbeParams::decode(&bytes).unwrap();
        assert_eq!(decoded, params);
        assert_eq!(
            ProbeParams::decode(&bytes[..20]).unwrap_err(),
            CaptureError::Truncated
        );
    }

    #[test]
    fn setup_packets_have_uvc_wire_layout() {
        let set_probe = probe_request(true, 1);
        assert_eq!(
            set_probe.to_bytes(),
            [0x21, 0x01, 0x00, 0x01, 0x01, 0x00, 34, 0]
        );
        let get_probe = probe_request(false, 1);
        assert_eq!(
            get_probe.to_bytes(),
            [0xA1, 0x81, 0x00, 0x01, 0x01, 0x00, 34, 0]
        );
        let commit = commit_request(1);
        assert_eq!(
            commit.to_bytes(),
            [0x21, 0x01, 0x00, 0x02, 0x01, 0x00, 34, 0]
        );
        let camera = entity_control_request(true, 0, 1, 0x02, 1);
        assert_eq!(
            camera.to_bytes(),
            [0x21, 0x01, 0x00, 0x02, 0x00, 0x01, 1, 0]
        );
        // Interface number 2, entity ID 5: entity in the high byte.
        let processing = entity_control_request(false, 2, 5, 0x03, 2);
        assert_eq!(
            processing.to_bytes(),
            [0xA1, 0x81, 0x00, 0x03, 0x02, 0x05, 2, 0]
        );
        assert_eq!(SetupPacket::from_bytes(&set_probe.to_bytes()), Some(set_probe));
        assert_eq!(SetupPacket::from_bytes(&[0; 7]), None);
    }

    #[test]
    fn endpoint_decoding_handles_high_bandwidth_multiplier() {
        let ep = StreamEndpoint {
            address: 0x81,
            transfer: EndpointTransfer::Isochronous,
            max_packet_size: 0x1400, // 1024 bytes, mult field 2 => 3 transactions
            interval: 1,
        };
        assert_eq!(ep.max_transfer_bytes(), 3072);
        let ep2 = StreamEndpoint {
            max_packet_size: 0x0200,
            ..ep
        };
        assert_eq!(ep2.max_transfer_bytes(), 512);
        assert_eq!(EndpointTransfer::Bulk.as_str(), "bulk");
    }

    #[test]
    fn bulk_streaming_endpoint_is_parsed_but_kernel_adapter_rejects_non_iso() {
        // Fixture offset 272 is bmAttributes of the VS streaming endpoint
        // (0x05 = isochronous asynchronous). Mark it bulk (0x02); the parser
        // still describes it honestly, while the kernel UVC adapter only
        // accepts isochronous endpoints for xHCI streaming.
        let mut descriptors = DESCRIPTORS.to_vec();
        assert_eq!(descriptors[269], 7);
        assert_eq!(descriptors[270], USB_DESC_ENDPOINT);
        assert_eq!(descriptors[272], 0x05);
        descriptors[272] = 0x02;
        let topology = parse_descriptors(&descriptors).unwrap();
        let endpoint = topology.streaming_endpoint.unwrap();
        assert_eq!(endpoint.transfer, EndpointTransfer::Bulk);
        assert_eq!(endpoint.address, 0x81);
        // Generic selection still works; transport capability is checked by
        // the kernel adapter before Probe/Commit.
        let selected = topology.select(VideoConfig::PREVIEW).unwrap();
        assert_eq!(selected.endpoint.transfer, EndpointTransfer::Bulk);
    }
}
