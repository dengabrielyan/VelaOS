//! Status snapshots and stable text lines for system properties and serial
//! diagnostics.

use core::fmt::{self, Write as _};

use crate::state::{CaptureError, LinkState, SourceKind, Verification};

/// Longest status line including the terminating NUL-less length.
pub const STATUS_LINE_LEN: usize = 112;
/// Maximum number of status lines kept.
pub const STATUS_MAX_LINES: usize = 10;

/// Audio capture status.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct AudioStatus {
    /// Recording is active (explicitly enabled and not stopped/failed).
    pub active: bool,
    /// Configured/actual source.
    pub source: SourceKind,
    /// Verification level of the source.
    pub verification: Verification,
    /// Link state.
    pub link: LinkState,
    /// Sample bytes stored in the current/last recording.
    pub bytes_recorded: u64,
    /// Sample frames stored in the current/last recording.
    pub frames_recorded: u64,
    /// Bytes that did not fit the WAV buffer.
    pub overflow_bytes: u64,
    /// Total WAV file size (header included) of the last finalized recording.
    pub finalized_bytes: u64,
    /// CRC-32 of the last finalized WAV, 0 if none.
    pub last_crc32: u32,
    /// Last controller error.
    pub last_error: Option<CaptureError>,
}

/// Video preview status.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct VideoStatus {
    /// Preview is active.
    pub active: bool,
    /// Configured/actual source.
    pub source: SourceKind,
    /// Verification level of the source.
    pub verification: Verification,
    /// Link state.
    pub link: LinkState,
    /// Validated frames delivered.
    pub frames: u64,
    /// Frames dropped by the assembler.
    pub dropped: u64,
    /// Complete frames rejected by JPEG/YUY2 validation.
    pub bad_frames: u64,
    /// Width of the latest validated frame.
    pub width: u16,
    /// Height of the latest validated frame.
    pub height: u16,
    /// Bytes of the latest validated frame.
    pub last_frame_bytes: usize,
    /// Sequence number of the latest validated frame.
    pub last_sequence: u32,
    /// Last transport/driver error.
    pub last_error: Option<CaptureError>,
}

/// Complete capture snapshot consumed by system properties/UI.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CaptureStatus {
    /// Visible microphone indicator: true only while recording is active.
    pub microphone_indicator: bool,
    /// Visible camera indicator: true only while preview is active.
    pub camera_indicator: bool,
    /// Audio details.
    pub audio: AudioStatus,
    /// Video details.
    pub video: VideoStatus,
}

impl CaptureStatus {
    /// Always true: capture and preview start only on an explicit enable.
    pub const fn explicit_enable_required(&self) -> bool {
        true
    }
}

/// Fixed-capacity multi-line text buffer (no allocation).
#[derive(Clone)]
pub struct StatusLines {
    buf: [[u8; STATUS_LINE_LEN]; STATUS_MAX_LINES],
    len: [usize; STATUS_MAX_LINES],
    count: usize,
}

impl Default for StatusLines {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusLines {
    /// Empty line set.
    pub const fn new() -> Self {
        Self {
            buf: [[0; STATUS_LINE_LEN]; STATUS_MAX_LINES],
            len: [0; STATUS_MAX_LINES],
            count: 0,
        }
    }

    /// Remove all lines.
    pub fn clear(&mut self) {
        self.count = 0;
        self.len = [0; STATUS_MAX_LINES];
    }

    /// Number of lines stored.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Line `index` as `&str` (empty when out of range).
    pub fn get(&self, index: usize) -> &str {
        if index >= self.count {
            return "";
        }
        let len = self.len[index].min(STATUS_LINE_LEN);
        core::str::from_utf8(&self.buf[index][..len]).unwrap_or("")
    }

    /// Append one ASCII/UTF-8 line (truncated at the buffer limit).
    pub fn push_line(&mut self, text: &str) {
        if self.count >= STATUS_MAX_LINES {
            return;
        }
        let slot = self.count;
        let bytes = text.as_bytes();
        let len = bytes.len().min(STATUS_LINE_LEN);
        // Truncate on a UTF-8 boundary when the text is non-ASCII.
        let mut cut = len;
        while cut > 0 && cut < bytes.len() && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        self.buf[slot][..cut].copy_from_slice(&bytes[..cut]);
        self.len[slot] = cut;
        self.count += 1;
    }
}

struct LineBuf {
    bytes: [u8; STATUS_LINE_LEN],
    len: usize,
}

impl fmt::Write for LineBuf {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let room = STATUS_LINE_LEN - self.len;
        let take = bytes.len().min(room);
        let mut cut = take;
        while cut > 0 && cut < bytes.len() && !s.is_char_boundary(cut) {
            cut -= 1;
        }
        self.bytes[self.len..self.len + cut].copy_from_slice(&bytes[..cut]);
        self.len += cut;
        Ok(())
    }
}

impl LineBuf {
    const fn new() -> Self {
        Self {
            bytes: [0; STATUS_LINE_LEN],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

fn error_str(error: Option<CaptureError>) -> &'static str {
    match error {
        Some(e) => e.as_str(),
        None => "none",
    }
}

/// Render a snapshot into stable status lines suitable for system properties
/// and serial logs.
pub fn write_status(status: &CaptureStatus, out: &mut StatusLines) {
    out.clear();
    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "Microphone: {} (indicator {})",
        if status.audio.active {
            "RECORDING"
        } else {
            "off"
        },
        if status.microphone_indicator { "ON" } else { "OFF" }
    );
    out.push_line(line.as_str());

    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "  source={} verification={} link={}",
        status.audio.source.as_str(),
        status.audio.verification.as_str(),
        status.audio.link.as_str()
    );
    out.push_line(line.as_str());

    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "  recorded={} B frames={} overflow={} B last_wav={} B crc32={:#010x} err={}",
        status.audio.bytes_recorded,
        status.audio.frames_recorded,
        status.audio.overflow_bytes,
        status.audio.finalized_bytes,
        status.audio.last_crc32,
        error_str(status.audio.last_error)
    );
    out.push_line(line.as_str());

    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "Camera: {} (indicator {})",
        if status.video.active {
            "PREVIEW"
        } else {
            "off"
        },
        if status.camera_indicator { "ON" } else { "OFF" }
    );
    out.push_line(line.as_str());

    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "  source={} verification={} link={}",
        status.video.source.as_str(),
        status.video.verification.as_str(),
        status.video.link.as_str()
    );
    out.push_line(line.as_str());

    let mut line = LineBuf::new();
    let _ = write!(
        line,
        "  frames={} dropped={} bad={} last={}x{} {} B seq={} err={}",
        status.video.frames,
        status.video.dropped,
        status.video.bad_frames,
        status.video.width,
        status.video.height,
        status.video.last_frame_bytes,
        status.video.last_sequence,
        error_str(status.video.last_error)
    );
    out.push_line(line.as_str());

    out.push_line("Privacy: capture starts OFF; explicit enable required");
}

/// Convenience wrapper returning rendered lines.
pub fn status_lines(status: &CaptureStatus) -> StatusLines {
    let mut lines = StatusLines::new();
    write_status(status, &mut lines);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_status_is_all_off_with_indicators_off() {
        let status = CaptureStatus::default();
        assert!(!status.microphone_indicator);
        assert!(!status.camera_indicator);
        assert!(!status.audio.active);
        assert!(!status.video.active);
        assert_eq!(status.audio.source, SourceKind::None);
        assert_eq!(status.video.verification, Verification::HardwareUntested);
        assert!(status.explicit_enable_required());
        let lines = status_lines(&status);
        assert_eq!(lines.count(), 7);
        assert_eq!(lines.get(0), "Microphone: off (indicator OFF)");
        assert_eq!(lines.get(3), "Camera: off (indicator OFF)");
        assert!(lines.get(6).contains("explicit enable required"));
        assert_eq!(lines.get(99), "");
    }

    #[test]
    fn active_status_renders_real_numbers_and_verification() {
        let mut status = CaptureStatus::default();
        status.microphone_indicator = true;
        status.camera_indicator = true;
        status.audio = AudioStatus {
            active: true,
            source: SourceKind::Virtual,
            verification: Verification::TransportVerified,
            link: LinkState::Streaming,
            bytes_recorded: 19200,
            frames_recorded: 4800,
            overflow_bytes: 0,
            finalized_bytes: 0,
            last_crc32: 0,
            last_error: None,
        };
        status.video = VideoStatus {
            active: true,
            source: SourceKind::Virtual,
            verification: Verification::TransportVerified,
            link: LinkState::Streaming,
            frames: 3,
            dropped: 1,
            bad_frames: 0,
            width: 64,
            height: 48,
            last_frame_bytes: 954,
            last_sequence: 3,
            last_error: Some(CaptureError::Transport),
        };
        let lines = status_lines(&status);
        assert_eq!(lines.get(0), "Microphone: RECORDING (indicator ON)");
        assert_eq!(
            lines.get(1),
            "  source=virtual verification=transport verified link=streaming"
        );
        assert!(lines.get(2).contains("recorded=19200 B frames=4800"));
        assert_eq!(lines.get(3), "Camera: PREVIEW (indicator ON)");
        assert!(lines.get(5).contains("frames=3 dropped=1 bad=0 last=64x48 954 B seq=3"));
        assert!(lines.get(5).contains("err=transport error"));
    }

    #[test]
    fn line_buffer_truncates_without_splitting_utf8_and_limits_lines() {
        let mut lines = StatusLines::new();
        let long = "я".repeat(STATUS_LINE_LEN); // 2 bytes per char
        lines.push_line(&long);
        let stored = lines.get(0);
        assert!(!stored.is_empty());
        assert!(stored.len() <= STATUS_LINE_LEN);
        assert!(stored.chars().all(|c| c == 'я'));
        for i in 0..20 {
            lines.push_line(&alloc_string(i));
        }
        assert_eq!(lines.count(), STATUS_MAX_LINES);
        lines.clear();
        assert_eq!(lines.count(), 0);
    }

    fn alloc_string(i: usize) -> String {
        format!("line {i}")
    }
}
