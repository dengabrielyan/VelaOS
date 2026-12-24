//! UVC payload headers and MJPEG/YUY2 frame reassembly.
//!
//! Streaming payloads carry a short header (`bHeaderLength`, `bmHeaderInfo`
//! and optional PTS/SCR fields) followed by frame bytes. The assembler turns
//! the sequence into complete frames, dropping frames on FID changes, the ERR
//! flag, truncation or buffer overflow while accounting for every byte.

use crate::state::CaptureError;

/// Frame ID toggles between consecutive frames.
pub const FLAG_FID: u8 = 0x01;
/// End Of Frame: this payload completes the frame.
pub const FLAG_EOF: u8 = 0x02;
/// Presentation timestamp (32-bit) follows the flags.
pub const FLAG_PTS: u8 = 0x04;
/// Source clock reference (32-bit: 16-bit SOF + 16-bit counter) follows.
pub const FLAG_SCR: u8 = 0x08;
/// Payload error: the frame must be dropped.
pub const FLAG_ERR: u8 = 0x40;
/// End Of Isochronous transfer (UVC 1.5); no extra bytes.
pub const FLAG_EOI: u8 = 0x80;

/// Decoded UVC payload header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PayloadHeader {
    /// `bHeaderLength`: offset of frame data in the payload.
    pub header_len: usize,
    /// Raw `bmHeaderInfo`.
    pub flags: u8,
    /// Frame ID bit.
    pub fid: bool,
    /// End of frame bit.
    pub end_of_frame: bool,
    /// Error bit: payload/frame must be dropped.
    pub error: bool,
    /// Presentation timestamp when the PTS flag is set.
    pub pts: Option<u32>,
    /// Source clock reference when the SCR flag is set.
    pub scr: Option<u32>,
}

impl PayloadHeader {
    /// Frame bytes following the header.
    pub fn data<'a>(&self, payload: &'a [u8]) -> &'a [u8] {
        let start = self.header_len.min(payload.len());
        &payload[start..]
    }
}

/// Parse the header at the start of one payload transfer.
pub fn parse_payload_header(payload: &[u8]) -> Result<PayloadHeader, CaptureError> {
    if payload.len() < 2 {
        return Err(CaptureError::Truncated);
    }
    let header_len = payload[0] as usize;
    let flags = payload[1];
    if header_len < 2 || header_len > payload.len() {
        return Err(CaptureError::InvalidDescriptor);
    }
    let mut offset = 2usize;
    let pts = if flags & FLAG_PTS != 0 {
        if header_len < offset + 4 {
            return Err(CaptureError::InvalidDescriptor);
        }
        let value = u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ]);
        offset += 4;
        Some(value)
    } else {
        None
    };
    let scr = if flags & FLAG_SCR != 0 {
        if header_len < offset + 4 {
            return Err(CaptureError::InvalidDescriptor);
        }
        let value = u32::from_le_bytes([
            payload[offset],
            payload[offset + 1],
            payload[offset + 2],
            payload[offset + 3],
        ]);
        Some(value)
    } else {
        None
    };
    Ok(PayloadHeader {
        header_len,
        flags,
        fid: flags & FLAG_FID != 0,
        end_of_frame: flags & FLAG_EOF != 0,
        error: flags & FLAG_ERR != 0,
        pts,
        scr,
    })
}

/// Completed-frame metadata returned by [`FrameAssembler::push`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameMeta {
    /// Bytes written to the caller's buffer.
    pub bytes: usize,
    /// Frame ID of the frame.
    pub fid: bool,
    /// Presentation timestamp if the stream carried one.
    pub pts: Option<u32>,
    /// Payload transfers that contributed to this frame.
    pub payloads: u32,
}

/// Counters of an assembler, useful for diagnostics and tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct AssemblerStats {
    /// Payload transfers offered.
    pub payloads: u64,
    /// Frame bytes inside payload headers.
    pub data_bytes: u64,
    /// Complete frames produced.
    pub frames_completed: u64,
    /// Frames dropped for any reason.
    pub frames_dropped: u64,
    /// Frame bytes discarded with dropped frames.
    pub bytes_dropped: u64,
    /// Payloads with a malformed header.
    pub invalid_headers: u64,
    /// Frames discarded because the next frame's FID arrived first.
    pub fid_truncated: u64,
    /// Frames discarded because they did not fit the output buffer.
    pub overflow_frames: u64,
}

/// Reassembles frames from a sequence of UVC payload transfers.
#[derive(Clone, Debug)]
pub struct FrameAssembler {
    in_frame: bool,
    dropping: bool,
    fid: bool,
    len: usize,
    seen: usize,
    pts: Option<u32>,
    payloads_in_frame: u32,
    stats: AssemblerStats,
}

impl FrameAssembler {
    /// Empty assembler.
    pub const fn new() -> Self {
        Self {
            in_frame: false,
            dropping: false,
            fid: false,
            len: 0,
            seen: 0,
            pts: None,
            payloads_in_frame: 0,
            stats: AssemblerStats {
                payloads: 0,
                data_bytes: 0,
                frames_completed: 0,
                frames_dropped: 0,
                bytes_dropped: 0,
                invalid_headers: 0,
                fid_truncated: 0,
                overflow_frames: 0,
            },
        }
    }

    /// Forget the in-flight frame and counters (used on stream start/stop).
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Drop only the partially received frame, keeping counters.
    pub fn reset_frame(&mut self) {
        self.in_frame = false;
        self.dropping = false;
        self.len = 0;
        self.seen = 0;
        self.pts = None;
        self.payloads_in_frame = 0;
    }

    /// Whether a frame is currently being assembled.
    pub fn in_frame(&self) -> bool {
        self.in_frame
    }

    /// Bytes of the in-flight frame stored so far.
    pub fn current_len(&self) -> usize {
        self.len
    }

    /// Counters snapshot.
    pub fn stats(&self) -> AssemblerStats {
        self.stats
    }

    fn drop_current(&mut self) {
        if self.in_frame {
            self.stats.frames_dropped += 1;
            self.stats.bytes_dropped += self.seen as u64;
        }
        self.reset_frame();
    }

    /// Feed one payload transfer; complete frames are written into `out` and
    /// returned. Malformed headers are counted and reported as an error while
    /// leaving any in-flight frame untouched.
    pub fn push(&mut self, payload: &[u8], out: &mut [u8]) -> Result<Option<FrameMeta>, CaptureError> {
        let header = match parse_payload_header(payload) {
            Ok(header) => header,
            Err(error) => {
                self.stats.invalid_headers += 1;
                return Err(error);
            }
        };
        self.stats.payloads += 1;
        let data = header.data(payload);
        self.stats.data_bytes += data.len() as u64;

        // A new FID before EOF means the previous frame was truncated.
        if self.in_frame && header.fid != self.fid {
            self.drop_current();
            self.stats.fid_truncated += 1;
        }
        if !self.in_frame {
            self.in_frame = true;
            // An ERR flag on the first payload poisons the whole frame until
            // EOF (or a FID change); otherwise a later clean payload could
            // start midway through a frame and pass validation by accident.
            self.dropping = header.error;
            self.fid = header.fid;
            self.len = 0;
            self.seen = 0;
            self.pts = header.pts;
            self.payloads_in_frame = 0;
        }
        self.payloads_in_frame += 1;

        if header.error {
            self.dropping = true;
            self.seen += data.len();
        } else if self.dropping || self.len + data.len() > out.len() {
            if !self.dropping {
                self.stats.overflow_frames += 1;
            }
            self.dropping = true;
            self.seen += data.len();
        } else {
            out[self.len..self.len + data.len()].copy_from_slice(data);
            self.len += data.len();
            self.seen += data.len();
        }

        if header.end_of_frame {
            if self.dropping || self.len == 0 {
                self.drop_current();
                return Ok(None);
            }
            let meta = FrameMeta {
                bytes: self.len,
                fid: self.fid,
                pts: self.pts,
                payloads: self.payloads_in_frame,
            };
            self.stats.frames_completed += 1;
            self.reset_frame();
            return Ok(Some(meta));
        }
        Ok(None)
    }
}

impl Default for FrameAssembler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(flags: u8, pts: Option<u32>, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(6 + data.len());
        match pts {
            Some(value) => {
                out.push(6);
                out.push(flags | FLAG_PTS);
                out.extend_from_slice(&value.to_le_bytes());
            }
            None => {
                out.push(2);
                out.push(flags);
            }
        }
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn header_parsing_covers_2_and_6_byte_headers_and_errors() {
        let h = parse_payload_header(&[2, FLAG_FID | FLAG_EOF, 1, 2]).unwrap();
        assert_eq!(h.header_len, 2);
        assert!(h.fid && h.end_of_frame && !h.error);
        assert_eq!(h.pts, None);
        assert_eq!(h.data(&[2, FLAG_FID | FLAG_EOF, 1, 2]), &[1, 2]);

        let mut raw = vec![6, FLAG_FID | FLAG_PTS, 0x78, 0x56, 0x34, 0x12];
        raw.extend_from_slice(&[9, 8, 7]);
        let h = parse_payload_header(&raw).unwrap();
        assert_eq!(h.pts, Some(0x1234_5678));
        assert_eq!(h.data(&raw), &[9, 8, 7]);

        // UVC 1.5 extras (SCR + EOI) with a longer header.
        let mut raw = vec![10, FLAG_FID | FLAG_EOF | FLAG_PTS | FLAG_SCR | FLAG_EOI, 1, 0, 0, 0, 0xAA, 0xBB, 0, 0];
        raw.extend_from_slice(&[0xEE]);
        let h = parse_payload_header(&raw).unwrap();
        assert_eq!(h.header_len, 10);
        assert_eq!(h.scr, Some(0xBBAA));
        assert!(h.end_of_frame);
        assert_eq!(h.data(&raw), &[0xEE]);

        assert_eq!(parse_payload_header(&[2]).unwrap_err(), CaptureError::Truncated);
        assert_eq!(
            parse_payload_header(&[1, 0, 0]).unwrap_err(),
            CaptureError::InvalidDescriptor
        );
        assert_eq!(
            parse_payload_header(&[9, 0, 0]).unwrap_err(),
            CaptureError::InvalidDescriptor
        );
        assert_eq!(
            parse_payload_header(&[4, FLAG_PTS, 0, 0, 0]).unwrap_err(),
            CaptureError::InvalidDescriptor
        );
        assert_eq!(
            parse_payload_header(&[4, FLAG_SCR, 0, 0, 0]).unwrap_err(),
            CaptureError::InvalidDescriptor
        );
    }

    #[test]
    fn assembler_joins_multi_payload_frame_with_pts() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 32];
        assert_eq!(asm.push(&payload(0, Some(100), b"abcd"), &mut out).unwrap(), None);
        assert!(asm.in_frame());
        assert_eq!(asm.current_len(), 4);
        assert_eq!(asm.push(&payload(0, Some(100), b"efgh"), &mut out).unwrap(), None);
        let meta = asm
            .push(&payload(FLAG_EOF, Some(100), b"ij"), &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(meta, FrameMeta { bytes: 10, fid: false, pts: Some(100), payloads: 3 });
        assert_eq!(&out[..10], b"abcdefghij");
        assert!(!asm.in_frame());
        let st = asm.stats();
        assert_eq!(st.frames_completed, 1);
        assert_eq!(st.frames_dropped, 0);
        assert_eq!(st.payloads, 3);
        assert_eq!(st.data_bytes, 10);
    }

    #[test]
    fn fid_toggle_and_errors_drop_only_bad_frames() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 32];
        // Frame 0 (FID=0) complete.
        asm.push(&payload(0, None, b"aa"), &mut out).unwrap();
        let m = asm.push(&payload(FLAG_EOF, None, b"bb"), &mut out).unwrap().unwrap();
        assert_eq!(m.bytes, 4);
        assert!(!m.fid);
        // Frame 1 (FID=1) complete with header-only EOF payload.
        asm.push(&payload(FLAG_FID, None, b"cc"), &mut out).unwrap();
        let m = asm.push(&payload(FLAG_FID | FLAG_EOF, None, b""), &mut out).unwrap().unwrap();
        assert_eq!(m.bytes, 2);
        assert!(m.fid);
        assert_eq!(&out[..2], b"cc");
        // Frame 2 (FID=0) with ERR in the middle is dropped entirely.
        asm.push(&payload(0, None, b"dd"), &mut out).unwrap();
        assert_eq!(asm.push(&payload(FLAG_ERR, None, b"ee"), &mut out).unwrap(), None);
        assert_eq!(asm.push(&payload(FLAG_EOF, None, b"ff"), &mut out).unwrap(), None);
        let st = asm.stats();
        assert_eq!(st.frames_completed, 2);
        assert_eq!(st.frames_dropped, 1);
        assert_eq!(st.bytes_dropped, 6);
        // Frame 3 (FID=1) is healthy again.
        let m = asm.push(&payload(FLAG_FID | FLAG_EOF, None, b"gg"), &mut out).unwrap().unwrap();
        assert_eq!(m.bytes, 2);
        assert_eq!(&out[..2], b"gg");
    }

    #[test]
    fn fid_change_before_eof_marks_previous_frame_dropped() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 32];
        asm.push(&payload(0, None, b"partial"), &mut out).unwrap();
        // FID flips to 1 without an EOF for FID 0.
        let m = asm.push(&payload(FLAG_FID | FLAG_EOF, None, b"next"), &mut out).unwrap().unwrap();
        assert_eq!(m.bytes, 4);
        assert_eq!(&out[..4], b"next");
        let st = asm.stats();
        assert_eq!(st.frames_completed, 1);
        assert_eq!(st.frames_dropped, 1);
        assert_eq!(st.fid_truncated, 1);
        assert_eq!(st.bytes_dropped, 7);
    }

    #[test]
    fn overflow_frame_is_dropped_and_next_frame_survives() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 8];
        asm.push(&payload(0, None, b"12345"), &mut out).unwrap();
        // 5 + 5 > 8: overflow, frame dropped at EOF.
        assert_eq!(asm.push(&payload(FLAG_EOF, None, b"67890"), &mut out).unwrap(), None);
        let st = asm.stats();
        assert_eq!(st.overflow_frames, 1);
        assert_eq!(st.frames_dropped, 1);
        assert_eq!(st.bytes_dropped, 10);
        // Next frame fits again.
        let m = asm
            .push(&payload(FLAG_FID | FLAG_EOF, None, b"xy"), &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(m.bytes, 2);
        assert_eq!(&out[..2], b"xy");
    }

    #[test]
    fn malformed_header_is_counted_and_does_not_break_inflight_frame() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 16];
        asm.push(&payload(0, None, b"abc"), &mut out).unwrap();
        assert_eq!(
            asm.push(&[1, 0], &mut out).unwrap_err(),
            CaptureError::InvalidDescriptor
        );
        assert_eq!(asm.push(&[2], &mut out).unwrap_err(), CaptureError::Truncated);
        let m = asm.push(&payload(FLAG_EOF, None, b"def"), &mut out).unwrap().unwrap();
        assert_eq!(m.bytes, 6);
        assert_eq!(&out[..6], b"abcdef");
        assert_eq!(asm.stats().invalid_headers, 2);
        assert_eq!(asm.stats().frames_dropped, 0);
    }

    #[test]
    fn error_before_frame_start_and_empty_frame_are_dropped() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 16];
        assert_eq!(asm.push(&payload(FLAG_ERR | FLAG_EOF, None, b"bad"), &mut out).unwrap(), None);
        assert_eq!(asm.push(&payload(FLAG_EOF, None, b""), &mut out).unwrap(), None);
        let st = asm.stats();
        assert_eq!(st.frames_completed, 0);
        assert_eq!(st.frames_dropped, 2);
        assert_eq!(st.bytes_dropped, 3);
    }

    #[test]
    fn error_payload_before_frame_start_discards_whole_frame() {
        let mut asm = FrameAssembler::new();
        let mut out = [0u8; 16];
        // ERR on the first payload, then a clean tail with EOF and the same
        // FID: the complete frame must be discarded, not started from the tail.
        assert_eq!(asm.push(&payload(FLAG_ERR, None, b"head"), &mut out).unwrap(), None);
        assert!(asm.in_frame());
        assert_eq!(asm.push(&payload(FLAG_EOF, None, b"tail"), &mut out).unwrap(), None);
        let st = asm.stats();
        assert_eq!(st.frames_completed, 0);
        assert_eq!(st.frames_dropped, 1);
        assert_eq!(st.bytes_dropped, 8);
        assert!(!asm.in_frame());
        // Next FID is healthy again.
        let m = asm
            .push(&payload(FLAG_FID | FLAG_EOF, None, b"good"), &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(m.bytes, 4);
        assert_eq!(&out[..4], b"good");
    }
}
