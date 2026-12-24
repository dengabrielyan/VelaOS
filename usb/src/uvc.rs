//! USB Video Class (UVC 1.0/1.1/1.5) descriptor model and minimal class
//! control/streaming transport helpers.

use crate::error::{Result, UsbError};
use crate::descriptor::EndpointInfo;

pub const UVC_CLASS_CODE: u8 = 0x0e;
pub const UVC_SUBCLASS_VIDEO_CONTROL: u8 = 0x01;
pub const UVC_SUBCLASS_VIDEO_STREAMING: u8 = 0x02;

pub const UVC_CS_INTERFACE: u8 = 0x24;
pub const UVC_CS_ENDPOINT: u8 = 0x25;

pub const UVC_VC_HEADER: u8 = 0x01;
pub const UVC_VC_INPUT_TERMINAL: u8 = 0x02;
pub const UVC_VC_OUTPUT_TERMINAL: u8 = 0x03;
pub const UVC_VC_CAMERA_TERMINAL: u8 = 0x04;
pub const UVC_VC_PROCESSING_UNIT: u8 = 0x05;
pub const UVC_VC_EXTENSION_UNIT: u8 = 0x06;

pub const UVC_VS_UNDEFINED: u8 = 0x00;
pub const UVC_VS_INPUT_HEADER: u8 = 0x01;
pub const UVC_VS_STILL_IMAGE_FRAME: u8 = 0x03;
pub const UVC_VS_FORMAT_UNCOMPRESSED: u8 = 0x04;
pub const UVC_VS_FRAME_UNCOMPRESSED: u8 = 0x05;
pub const UVC_VS_FORMAT_MJPEG: u8 = 0x06;
pub const UVC_VS_FRAME_MJPEG: u8 = 0x07;

pub const UVC_SET_CUR: u8 = 0x01;
pub const UVC_GET_CUR: u8 = 0x81;
pub const UVC_GET_MIN: u8 = 0x82;
pub const UVC_GET_MAX: u8 = 0x83;
pub const UVC_GET_RES: u8 = 0x84;
pub const UVC_GET_LEN: u8 = 0x85;
pub const UVC_GET_INFO: u8 = 0x86;
pub const UVC_GET_DEF: u8 = 0x87;

pub const UVC_VS_PROBE_CONTROL: u8 = 0x01;
pub const UVC_VS_COMMIT_CONTROL: u8 = 0x02;

pub const UVC_TERMINAL_INPUT: u16 = 0x0201;
pub const UVC_TERMINAL_OUTPUT: u16 = 0x0101;

pub const UVC_MAX_FORMATS: usize = 4;
pub const UVC_MAX_FRAMES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UvcFrame {
    pub frame_index: u8,
    pub capabilities: u8,
    pub width: u16,
    pub height: u16,
    pub min_interval: u32,
    pub max_interval: u32,
    pub default_interval: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UvcFormat {
    pub format_index: u8,
    pub num_frames: u8,
    pub guid: [u8; 16],
    pub bits_per_pixel: u8,
    pub default_frame_index: u8,
    pub frames: [UvcFrame; UVC_MAX_FRAMES],
    pub frame_count: u8,
}

/// Parsed UVC control+streaming topology from a configuration descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvcInfo {
    pub vc_interface: Option<u8>,
    pub vs_interface: Option<u8>,
    pub bcd_uvc: u16,
    pub clock_frequency: u32,
    pub camera_terminal_id: Option<u8>,
    pub output_terminal_id: Option<u8>,
    pub processing_unit_id: Option<u8>,
    pub streaming_endpoint_address: Option<u8>,
    pub streaming_endpoint_info: Option<EndpointInfo>,
    pub streaming_max_packet: u16,
    pub streaming_interval: u8,
    pub streaming_dci: Option<u8>,
    pub streaming_transfer_type: u8,
    pub still_capture_method: u8,
    pub trigger_support: u8,
    pub trigger_usage: u8,
    pub control_size: u8,
    pub format_count: u8,
    pub formats: [UvcFormat; UVC_MAX_FORMATS],
}

impl Default for UvcInfo {
    fn default() -> Self {
        Self {
            vc_interface: None,
            vs_interface: None,
            bcd_uvc: 0,
            clock_frequency: 0,
            camera_terminal_id: None,
            output_terminal_id: None,
            processing_unit_id: None,
            streaming_endpoint_address: None,
            streaming_endpoint_info: None,
            streaming_max_packet: 0,
            streaming_interval: 0,
            streaming_dci: None,
            streaming_transfer_type: 0,
            still_capture_method: 0,
            trigger_support: 0,
            trigger_usage: 0,
            control_size: 0,
            format_count: 0,
            formats: [UvcFormat::default(); UVC_MAX_FORMATS],
        }
    }
}

impl UvcInfo {
    /// True when both VideoControl and VideoStreaming interfaces were parsed.
    pub const fn present(&self) -> bool {
        self.vc_interface.is_some() && self.vs_interface.is_some()
    }

    pub fn first_frame(&self) -> Option<(UvcFormat, UvcFrame)> {
        for i in 0..self.format_count as usize {
            let format = self.formats[i];
            if format.frame_count > 0 {
                return Some((format, format.frames[0]));
            }
        }
        None
    }

    /// Parse one class-specific VideoControl interface descriptor (type 0x24).
    pub(crate) fn parse_vc_descriptor(&mut self, desc: &[u8]) {
        if desc.len() < 3 || desc[1] != UVC_CS_INTERFACE {
            return;
        }
        match desc[2] {
            UVC_VC_HEADER if desc.len() >= 12 => {
                self.bcd_uvc = u16::from_le_bytes([desc[3], desc[4]]);
                self.clock_frequency = u32::from_le_bytes([desc[7], desc[8], desc[9], desc[10]]);
            }
            UVC_VC_INPUT_TERMINAL if desc.len() >= 6 => {
                let id = desc[3];
                let terminal_type = u16::from_le_bytes([desc[4], desc[5]]);
                if terminal_type == UVC_TERMINAL_INPUT {
                    self.camera_terminal_id = Some(id);
                }
            }
            UVC_VC_OUTPUT_TERMINAL if desc.len() >= 6 => {
                self.output_terminal_id = Some(desc[3]);
            }
            UVC_VC_PROCESSING_UNIT if desc.len() >= 4 => {
                self.processing_unit_id = Some(desc[3]);
            }
            _ => {}
        }
    }

    /// Parse one class-specific VideoStreaming interface descriptor.
    pub(crate) fn parse_vs_descriptor(&mut self, desc: &[u8]) {
        if desc.len() < 3 || desc[1] != UVC_CS_INTERFACE {
            return;
        }
        match desc[2] {
            UVC_VS_INPUT_HEADER if desc.len() >= 13 => {
                // UVC 1.0/1.1 header: bNumFormats at 3, wTotalLength 4..5,
                // bEndpointAddress at 6, bTerminalLink 8, bStillCaptureMethod 9,
                // bTriggerSupport 10, bTriggerUsage 11, bControlSize 12.
                self.streaming_endpoint_address = Some(desc[6]);
                self.still_capture_method = desc[9];
                self.trigger_support = desc[10];
                self.trigger_usage = desc[11];
                self.control_size = desc[12];
            }
            UVC_VS_FORMAT_UNCOMPRESSED | UVC_VS_FORMAT_MJPEG if desc.len() >= 27 => {
                let index = desc[3];
                let slot = if let Some(pos) = (0..self.format_count as usize)
                    .find(|&n| self.formats[n].format_index == index)
                {
                    pos
                } else {
                    if self.format_count as usize >= UVC_MAX_FORMATS {
                        return;
                    }
                    let pos = self.format_count as usize;
                    self.formats[pos] = UvcFormat::default();
                    self.format_count += 1;
                    pos
                };
                let format = &mut self.formats[slot];
                format.format_index = index;
                format.num_frames = desc[4];
                format.guid.copy_from_slice(&desc[5..21]);
                format.bits_per_pixel = desc[21];
                format.default_frame_index = desc[22];
            }
            UVC_VS_FRAME_UNCOMPRESSED | UVC_VS_FRAME_MJPEG if desc.len() >= 18 => {
                let format_index = self
                    .formats
                    .iter()
                    .take(self.format_count as usize)
                    .rposition(|f| f.num_frames > 0)
                    .unwrap_or(0);
                if format_index >= self.format_count as usize {
                    return;
                }
                let frame_index = desc[3];
                let format = &mut self.formats[format_index];
                let slot = if let Some(pos) = (0..format.frame_count as usize)
                    .find(|&n| format.frames[n].frame_index == frame_index)
                {
                    pos
                } else {
                    if format.frame_count as usize >= UVC_MAX_FRAMES {
                        return;
                    }
                    let pos = format.frame_count as usize;
                    format.frames[pos] = UvcFrame::default();
                    format.frame_count += 1;
                    pos
                };
                let frame = &mut format.frames[slot];
                frame.frame_index = frame_index;
                frame.capabilities = desc[4];
                frame.width = u16::from_le_bytes([desc[5], desc[6]]);
                frame.height = u16::from_le_bytes([desc[7], desc[8]]);
                frame.min_interval = u32::from_le_bytes([desc[9], desc[10], desc[11], desc[12]]);
                frame.max_interval = u32::from_le_bytes([desc[13], desc[14], desc[15], desc[16]]);
                // dwDefaultFrameInterval is at offset 17 when bLength >= 22.
                frame.default_interval = if desc.len() >= 22 {
                    u32::from_le_bytes([desc[17], desc[18], desc[19], desc[20]])
                } else {
                    frame.min_interval
                };
            }
            _ => {}
        }
    }

    pub(crate) fn resolve_streaming_endpoint(
        &mut self,
        endpoints: &[crate::descriptor::EndpointInfo],
    ) {
        let Some(address) = self.streaming_endpoint_address else {
            return;
        };
        if let Some(ep) = endpoints
            .iter()
            .take(endpoints.len().min(64))
            .find(|ep| ep.address == address)
        {
            self.streaming_max_packet = ep.max_packet;
            self.streaming_interval = ep.interval;
            self.streaming_dci = Some(ep.dci);
            self.streaming_transfer_type = ep.transfer_type;
            self.streaming_endpoint_info = Some(*ep);
        }
    }
}

/// UVC VS Probe/Commit control payload (34 bytes UVC 1.0/1.1, 48 bytes UVC 1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UvcProbeCommit {
    pub hint: u16,
    pub format_index: u8,
    pub frame_index: u8,
    pub frame_interval: u32,
    pub key_frame_rate: u16,
    pub p_frame_rate: u16,
    pub comp_quality: u16,
    pub comp_window_size: u16,
    pub delay: u16,
    pub max_video_frame_size: u32,
    pub max_payload_transfer_size: u32,
    pub clock_frequency: u32,
    pub framing_info: u8,
    pub preferred_version: u8,
    pub min_version: u8,
    pub max_version: u8,
    // UVC 1.5 tail (valid when encoded length >= 48).
    pub usage: u8,
    pub bit_depth_luma: u8,
    pub settings: u8,
    pub max_ref_frames_plus1: u8,
    pub rate_control_modes: u16,
    pub layout_per_stream: [u16; 4],
}

impl UvcProbeCommit {
    pub const UVC11_LEN: usize = 34;
    pub const UVC15_LEN: usize = 48;

    pub fn encode(&self, out: &mut [u8], uvc15: bool) -> Result<usize> {
        let needed = if uvc15 { Self::UVC15_LEN } else { Self::UVC11_LEN };
        if out.len() < needed {
            return Err(UsbError::BufferTooLarge);
        }
        out[..needed].fill(0);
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
        if uvc15 {
            out[34] = self.usage;
            out[35] = self.bit_depth_luma;
            out[36] = self.settings;
            out[37] = self.max_ref_frames_plus1;
            out[38..40].copy_from_slice(&self.rate_control_modes.to_le_bytes());
            for (i, value) in self.layout_per_stream.iter().enumerate() {
                let off = 40 + i * 2;
                out[off..off + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
        Ok(needed)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < Self::UVC11_LEN {
            return Err(UsbError::InvalidDescriptor);
        }
        let mut value = Self {
            hint: u16::from_le_bytes([bytes[0], bytes[1]]),
            format_index: bytes[2],
            frame_index: bytes[3],
            frame_interval: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            key_frame_rate: u16::from_le_bytes([bytes[8], bytes[9]]),
            p_frame_rate: u16::from_le_bytes([bytes[10], bytes[11]]),
            comp_quality: u16::from_le_bytes([bytes[12], bytes[13]]),
            comp_window_size: u16::from_le_bytes([bytes[14], bytes[15]]),
            delay: u16::from_le_bytes([bytes[16], bytes[17]]),
            max_video_frame_size: u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]),
            max_payload_transfer_size: u32::from_le_bytes([
                bytes[22], bytes[23], bytes[24], bytes[25],
            ]),
            clock_frequency: u32::from_le_bytes([bytes[26], bytes[27], bytes[28], bytes[29]]),
            framing_info: bytes[30],
            preferred_version: bytes[31],
            min_version: bytes[32],
            max_version: bytes[33],
            ..Self::default()
        };
        if bytes.len() >= Self::UVC15_LEN {
            value.usage = bytes[34];
            value.bit_depth_luma = bytes[35];
            value.settings = bytes[36];
            value.max_ref_frames_plus1 = bytes[37];
            value.rate_control_modes = u16::from_le_bytes([bytes[38], bytes[39]]);
            for i in 0..4 {
                let off = 40 + i * 2;
                value.layout_per_stream[i] = u16::from_le_bytes([bytes[off], bytes[off + 1]]);
            }
        }
        Ok(value)
    }
}

/// Class-specific UVC control tuple to feed into standard control transfers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvcControl {
    pub bm_request_type: u8,
    pub b_request: u8,
    pub w_value: u16,
    pub w_index: u16,
}

impl UvcControl {
    /// VideoControl/entity class request (`GET_*` / `SET_CUR`).
    pub const fn interface(
        direction_in: bool,
        request: u8,
        selector: u8,
        entity_id: u8,
        interface: u8,
    ) -> Self {
        Self {
            bm_request_type: if direction_in { 0xA1 } else { 0x21 },
            b_request: request,
            w_value: (selector as u16) << 8,
            w_index: ((entity_id as u16) << 8) | interface as u16,
        }
    }

    /// VideoStreaming interface request (Probe/Commit on interface, entity 0).
    pub const fn streaming(direction_in: bool, request: u8, selector: u8, interface: u8) -> Self {
        Self {
            bm_request_type: if direction_in { 0xA1 } else { 0x21 },
            b_request: request,
            w_value: (selector as u16) << 8,
            w_index: interface as u16,
        }
    }
}

/// Parsed UVC payload header at the start of an isochronous/bulk payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UvcPayloadHeader {
    pub header_len: u8,
    pub fid: bool,
    pub eof: bool,
    pub pts_present: bool,
    pub scr_present: bool,
    pub error: bool,
    pub pts: Option<u32>,
    pub scr: Option<u16>,
    pub payload_offset: usize,
}

impl UvcPayloadHeader {
    pub fn parse(packet: &[u8]) -> Result<Self> {
        if packet.len() < 2 {
            return Err(UsbError::InvalidReport);
        }
        let header_len = packet[0];
        let info = packet[1];
        if header_len < 2 || header_len as usize > packet.len() {
            return Err(UsbError::InvalidReport);
        }
        let pts_present = info & (1 << 2) != 0;
        let scr_present = info & (1 << 3) != 0;
        let mut offset = 2usize;
        let pts = if pts_present {
            if offset + 4 > header_len as usize {
                return Err(UsbError::InvalidReport);
            }
            let value = u32::from_le_bytes([
                packet[offset],
                packet[offset + 1],
                packet[offset + 2],
                packet[offset + 3],
            ]);
            offset += 4;
            Some(value)
        } else {
            None
        };
        let scr = if scr_present {
            if offset + 2 > header_len as usize {
                return Err(UsbError::InvalidReport);
            }
            let value = u16::from_le_bytes([packet[offset], packet[offset + 1]]);
            offset += 2;
            Some(value)
        } else {
            None
        };
        let _ = offset;
        Ok(Self {
            header_len,
            fid: info & 1 != 0,
            eof: info & 2 != 0,
            pts_present,
            scr_present,
            error: info & (1 << 6) != 0,
            pts,
            scr,
            payload_offset: header_len as usize,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_commit_roundtrips_11_and_15() {
        let value = UvcProbeCommit {
            hint: 0x0003,
            format_index: 1,
            frame_index: 2,
            frame_interval: 333_333,
            max_video_frame_size: 614_400,
            max_payload_transfer_size: 3072,
            clock_frequency: 48_000_000,
            framing_info: 0x05,
            preferred_version: 1,
            min_version: 1,
            max_version: 1,
            ..UvcProbeCommit::default()
        };
        let mut buf = [0u8; 48];
        assert_eq!(value.encode(&mut buf, false).unwrap(), 34);
        assert_eq!(UvcProbeCommit::decode(&buf[..34]).unwrap(), value);
        let mut value15 = value;
        value15.usage = 1;
        value15.bit_depth_luma = 8;
        value15.settings = 2;
        value15.max_ref_frames_plus1 = 1;
        value15.rate_control_modes = 0x0102;
        value15.layout_per_stream = [11, 22, 33, 44];
        assert_eq!(value15.encode(&mut buf, true).unwrap(), 48);
        assert_eq!(UvcProbeCommit::decode(&buf).unwrap(), value15);
        assert!(UvcProbeCommit::decode(&buf[..33]).is_err());
    }

    #[test]
    fn payload_header_flags_and_offsets() {
        let normal = [2, 0x03, 0xaa, 0xbb];
        let header = UvcPayloadHeader::parse(&normal).unwrap();
        assert!(header.fid && header.eof && !header.pts_present);
        assert_eq!(header.payload_offset, 2);

        let mut with_pts = [2u8, 0x04, 0x78, 0x56, 0x34, 0x12];
        with_pts[0] = 6;
        let header = UvcPayloadHeader::parse(&with_pts).unwrap();
        assert_eq!(header.pts, Some(0x1234_5678));
        assert_eq!(header.payload_offset, 6);

        assert!(UvcPayloadHeader::parse(&[2, 0x04, 0]).is_err());
        assert!(UvcPayloadHeader::parse(&[1, 0]).is_err());
    }

    #[test]
    fn control_tuple_builders() {
        let c = UvcControl::interface(true, UVC_GET_INFO, 0x02, 3, 1);
        assert_eq!(c.bm_request_type, 0xA1);
        assert_eq!(c.w_value, 0x0200);
        assert_eq!(c.w_index, 0x0301);
        let p = UvcControl::streaming(false, UVC_SET_CUR, UVC_VS_PROBE_CONTROL, 2);
        assert_eq!(p.bm_request_type, 0x21);
        assert_eq!(p.w_value, 0x0100);
        assert_eq!(p.w_index, 0x0002);
    }

    #[test]
    fn parses_vc_and_vs_descriptors() {
        let mut info = UvcInfo::default();
        info.vc_interface = Some(0);
        info.vs_interface = Some(1);
        info.parse_vc_descriptor(&[
            13, 0x24, UVC_VC_HEADER, 0x00, 0x01, 0x0d, 0x00, 0x00, 0x36, 0x6e, 0x01, 0x01, 0x01,
        ]);
        info.parse_vc_descriptor(&[6, 0x24, UVC_VC_INPUT_TERMINAL, 1, 0x01, 0x02]);
        info.parse_vc_descriptor(&[9, 0x24, UVC_VC_OUTPUT_TERMINAL, 2, 0x01, 0x01, 0, 1, 0]);
        info.parse_vs_descriptor(&[
            13, 0x24, UVC_VS_INPUT_HEADER, 1, 0x0b, 0x00, 0x83, 0, 1, 0, 0, 0, 1,
        ]);
        let mut format = [0u8; 27];
        format[0] = 27;
        format[1] = 0x24;
        format[2] = UVC_VS_FORMAT_UNCOMPRESSED;
        format[3] = 1;
        format[4] = 1;
        format[5..9].copy_from_slice(b"YUY2");
        format[21] = 16;
        format[22] = 1;
        info.parse_vs_descriptor(&format);
        let mut frame = [0u8; 22];
        frame[0] = 22;
        frame[1] = 0x24;
        frame[2] = UVC_VS_FRAME_UNCOMPRESSED;
        frame[3] = 1;
        frame[5..7].copy_from_slice(&640u16.to_le_bytes());
        frame[7..9].copy_from_slice(&480u16.to_le_bytes());
        frame[9..13].copy_from_slice(&333_333u32.to_le_bytes());
        frame[13..17].copy_from_slice(&333_333u32.to_le_bytes());
        frame[17..21].copy_from_slice(&333_333u32.to_le_bytes());
        info.parse_vs_descriptor(&frame);
        assert!(info.present());
        assert_eq!(info.bcd_uvc, 0x0100);
        assert_eq!(info.camera_terminal_id, Some(1));
        assert_eq!(info.output_terminal_id, Some(2));
        assert_eq!(info.streaming_endpoint_address, Some(0x83));
        assert_eq!(info.first_frame().unwrap().1.width, 640);
        assert_eq!(info.first_frame().unwrap().1.height, 480);
        assert_eq!(info.first_frame().unwrap().0.bits_per_pixel, 16);
    }
}
