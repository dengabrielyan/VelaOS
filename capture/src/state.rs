//! Shared vocabulary of the capture stack.
//!
//! Capture is privacy sensitive: every stream starts `Detached`/idle and can
//! only become `Streaming` through an explicit `start_*` call. The types here
//! make the difference between a working transport, a parser exercise and
//! untested real hardware visible in status snapshots.

/// State of one capture link (audio controller or camera transport).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LinkState {
    /// No link configured or no device present.
    #[default]
    Detached,
    /// Configured and released; ready for an explicit enable.
    Idle,
    /// Explicitly enabled and delivering data.
    Streaming,
    /// The link failed; it must be stopped/released before re-enabling.
    Error,
}

impl LinkState {
    /// Stable ASCII label for status lines.
    pub const fn as_str(self) -> &'static str {
        match self {
            LinkState::Detached => "detached",
            LinkState::Idle => "idle",
            LinkState::Streaming => "streaming",
            LinkState::Error => "error",
        }
    }
}

/// Where captured data comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SourceKind {
    /// No source.
    #[default]
    None,
    /// A real device through a kernel driver (HDA, xHCI/UVC).
    Hardware,
    /// Synthetic PCM or a virtual camera built from recorded frames.
    Virtual,
}

impl SourceKind {
    /// Stable ASCII label for status lines.
    pub const fn as_str(self) -> &'static str {
        match self {
            SourceKind::None => "none",
            SourceKind::Hardware => "hardware",
            SourceKind::Virtual => "virtual",
        }
    }
}

/// How far a capture path has actually been verified.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Verification {
    /// The complete capture path (controller/transport -> session -> WAV or
    /// validated preview frame) was executed end to end. With
    /// [`SourceKind::Virtual`] this proves the virtual transport and all
    /// parsing/buffering, never real hardware; with [`SourceKind::Hardware`]
    /// it means real devices were exercised.
    TransportVerified,
    /// Descriptor/payload parsing was exercised against recorded test data
    /// only; no live transport was driven.
    ParserTested,
    /// Real hardware was not exercised.
    #[default]
    HardwareUntested,
}

impl Verification {
    /// Stable ASCII label for status lines.
    pub const fn as_str(self) -> &'static str {
        match self {
            Verification::TransportVerified => "transport verified",
            Verification::ParserTested => "parser tested",
            Verification::HardwareUntested => "hardware untested",
        }
    }
}

/// Errors returned by capture links and sessions. `&'static str` keeps the
/// crate `no_std` without pulling in `core::fmt` machinery for every error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptureError {
    /// No configured source or hardware is absent.
    NotAvailable,
    /// PCM format is not supported or malformed.
    InvalidFormat,
    /// A stream is already active.
    AlreadyActive,
    /// No stream is active.
    NotActive,
    /// Caller-provided buffer is too small.
    BufferTooSmall,
    /// A USB/UVC descriptor or payload header is malformed.
    InvalidDescriptor,
    /// Input data ended before the descriptor declared.
    Truncated,
    /// Transport or device I/O failed.
    Transport,
    /// Requested format/frame is not offered by the device.
    Unsupported,
    /// Control request was rejected by the device.
    Protocol,
    /// Frame or sample did not pass validation.
    InvalidData,
}

impl CaptureError {
    /// Stable ASCII label for diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            CaptureError::NotAvailable => "not available",
            CaptureError::InvalidFormat => "invalid format",
            CaptureError::AlreadyActive => "already active",
            CaptureError::NotActive => "not active",
            CaptureError::BufferTooSmall => "buffer too small",
            CaptureError::InvalidDescriptor => "invalid descriptor",
            CaptureError::Truncated => "truncated",
            CaptureError::Transport => "transport error",
            CaptureError::Unsupported => "unsupported",
            CaptureError::Protocol => "protocol error",
            CaptureError::InvalidData => "invalid data",
        }
    }
}

/// Linear PCM format. RustOS capture/native recording uses signed 16-bit
/// little-endian samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PcmFormat {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// 1 (mono) or 2 (stereo).
    pub channels: u16,
    /// Bits per sample; only 16 is supported.
    pub bits: u16,
}

impl PcmFormat {
    /// 48 kHz, stereo, 16-bit: the native RustOS capture format.
    pub const CD: PcmFormat = PcmFormat {
        sample_rate: 48_000,
        channels: 2,
        bits: 16,
    };
    /// 48 kHz, mono, 16-bit.
    pub const VOICE: PcmFormat = PcmFormat {
        sample_rate: 48_000,
        channels: 1,
        bits: 16,
    };

    /// Validate the format subset accepted by the recorder and controller.
    pub const fn validate(&self) -> Result<(), CaptureError> {
        if self.bits != 16 {
            return Err(CaptureError::InvalidFormat);
        }
        if self.channels != 1 && self.channels != 2 {
            return Err(CaptureError::InvalidFormat);
        }
        if self.sample_rate < 8_000 || self.sample_rate > 96_000 {
            return Err(CaptureError::InvalidFormat);
        }
        Ok(())
    }

    /// Bytes per sample frame (all channels).
    pub const fn frame_bytes(&self) -> usize {
        (self.channels as usize) * ((self.bits / 8) as usize)
    }

    /// Bytes per second at this format.
    pub const fn bytes_per_second(&self) -> u32 {
        self.sample_rate * (self.frame_bytes() as u32)
    }
}

/// Number of 16-bit samples per frame for `format` (1 or 2).
pub const fn samples_per_frame(format: PcmFormat) -> usize {
    format.channels as usize
}
