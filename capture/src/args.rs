//! Strict parser for the capture configuration string.
//!
//! The kernel reads this string from the QEMU `fw_cfg` file
//! `opt/rustos/capture` (see `vm/capture.sh`). With no string, or with any
//! malformed value, capture stays completely off: parsing never enables a
//! stream implicitly and never guesses.

/// Longest configuration string accepted.
pub const MAX_ARGS_LEN: usize = 256;

/// Audio source selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AudioMode {
    /// No audio capture link.
    #[default]
    Off,
    /// Synthetic PCM sine source (virtual tests).
    Virtual,
    /// Real HDA input path through the audio driver (reported as
    /// `HardwareUntested` until verified).
    Hda,
}

impl AudioMode {
    /// Stable ASCII label.
    pub const fn as_str(self) -> &'static str {
        match self {
            AudioMode::Off => "off",
            AudioMode::Virtual => "virtual",
            AudioMode::Hda => "hda",
        }
    }
}

/// Video source selection.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VideoMode {
    /// No camera link.
    #[default]
    Off,
    /// Virtual UVC camera over recorded frames.
    Virtual,
    /// Real UVC camera through the USB stack (reported as
    /// `HardwareUntested` until verified).
    Uvc,
}

impl VideoMode {
    /// Stable ASCII label.
    pub const fn as_str(self) -> &'static str {
        match self {
            VideoMode::Off => "off",
            VideoMode::Virtual => "virtual",
            VideoMode::Uvc => "uvc",
        }
    }
}

/// Parsed capture configuration. Defaults: everything off, no selftest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CaptureArgs {
    /// Audio source.
    pub audio: AudioMode,
    /// Video source.
    pub video: VideoMode,
    /// Run the virtual selftest at init (explicit test request only).
    pub selftest: bool,
    /// Requested PCM milliseconds for the virtual selftest.
    pub pcm_ms: u32,
    /// Requested preview frames for the virtual selftest.
    pub frames: u16,
    /// WAV buffer capacity in KiB.
    pub wav_kb: u16,
}

impl CaptureArgs {
    /// Safe default: every stream off, no selftest.
    pub const DEFAULT: CaptureArgs = CaptureArgs {
        audio: AudioMode::Off,
        video: VideoMode::Off,
        selftest: false,
        pcm_ms: 100,
        frames: 3,
        wav_kb: 64,
    };

    /// Parse a comma-separated `key=value` list. An empty string is the
    /// default (all off).
    pub fn parse(input: &str) -> Result<CaptureArgs, ArgsError> {
        let trimmed = input.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
        if trimmed.len() > MAX_ARGS_LEN {
            return Err(ArgsError::TooLong);
        }
        let mut args = CaptureArgs::DEFAULT;
        if trimmed.is_empty() {
            return Ok(args);
        }
        for raw in trimmed.split(',') {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            let Some((key, value)) = token.split_once('=') else {
                return Err(ArgsError::MissingValue);
            };
            let key = key.trim();
            let value = value.trim();
            if value.is_empty() {
                return Err(ArgsError::MissingValue);
            }
            match key {
                "audio" => {
                    args.audio = match value {
                        "off" => AudioMode::Off,
                        "virtual" => AudioMode::Virtual,
                        "hda" => AudioMode::Hda,
                        _ => return Err(ArgsError::InvalidValue),
                    };
                }
                "video" => {
                    args.video = match value {
                        "off" => VideoMode::Off,
                        "virtual" => VideoMode::Virtual,
                        "uvc" => VideoMode::Uvc,
                        _ => return Err(ArgsError::InvalidValue),
                    };
                }
                "selftest" => {
                    args.selftest = match value {
                        "1" | "true" | "yes" | "on" => true,
                        "0" | "false" | "no" | "off" => false,
                        _ => return Err(ArgsError::InvalidValue),
                    };
                }
                "pcm_ms" => {
                    let n = parse_u32(value)?;
                    if !(10..=5000).contains(&n) {
                        return Err(ArgsError::InvalidValue);
                    }
                    args.pcm_ms = n;
                }
                "frames" => {
                    let n = parse_u32(value)?;
                    if !(1..=1000).contains(&n) {
                        return Err(ArgsError::InvalidValue);
                    }
                    args.frames = n as u16;
                }
                "wav_kb" => {
                    let n = parse_u32(value)?;
                    if !(8..=1024).contains(&n) {
                        return Err(ArgsError::InvalidValue);
                    }
                    args.wav_kb = n as u16;
                }
                _ => return Err(ArgsError::UnknownKey),
            }
        }
        Ok(args)
    }

    /// Whether every capture source is off.
    pub fn all_off(&self) -> bool {
        self.audio == AudioMode::Off && self.video == VideoMode::Off
    }
}

fn parse_u32(text: &str) -> Result<u32, ArgsError> {
    if text.is_empty() || text.len() > 9 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ArgsError::InvalidValue);
    }
    let mut value = 0u32;
    for byte in text.bytes() {
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add((byte - b'0') as u32))
            .ok_or(ArgsError::InvalidValue)?;
    }
    Ok(value)
}

/// Parse failure. Every variant means "capture stays off".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArgsError {
    /// String exceeds [`MAX_ARGS_LEN`].
    TooLong,
    /// `key=value` expected.
    MissingValue,
    /// Key is not recognised.
    UnknownKey,
    /// Value is not valid for its key.
    InvalidValue,
}

impl ArgsError {
    /// Stable ASCII label.
    pub const fn as_str(self) -> &'static str {
        match self {
            ArgsError::TooLong => "configuration too long",
            ArgsError::MissingValue => "missing key=value",
            ArgsError::UnknownKey => "unknown key",
            ArgsError::InvalidValue => "invalid value",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_default_to_everything_off() {
        for input in ["", "   ", "\0\0", " , , "] {
            let args = CaptureArgs::parse(input).unwrap();
            assert_eq!(args, CaptureArgs::DEFAULT);
            assert!(args.all_off());
            assert!(!args.selftest);
            assert_eq!(args.audio, AudioMode::Off);
            assert_eq!(args.video, VideoMode::Off);
        }
    }

    #[test]
    fn virtual_selftest_string_parses() {
        let args =
            CaptureArgs::parse("audio=virtual,video=virtual,selftest=1,pcm_ms=250,frames=5,wav_kb=128")
                .unwrap();
        assert_eq!(args.audio, AudioMode::Virtual);
        assert_eq!(args.video, VideoMode::Virtual);
        assert!(args.selftest);
        assert_eq!(args.pcm_ms, 250);
        assert_eq!(args.frames, 5);
        assert_eq!(args.wav_kb, 128);
        let hda = CaptureArgs::parse("audio=hda,video=uvc").unwrap();
        assert_eq!(hda.audio, AudioMode::Hda);
        assert_eq!(hda.video, VideoMode::Uvc);
        assert!(!hda.selftest);
        assert!(CaptureArgs::parse("selftest=true").unwrap().selftest);
        assert!(!CaptureArgs::parse("selftest=0").unwrap().selftest);
    }

    #[test]
    fn unknown_keys_and_bad_values_are_rejected() {
        let cases = [
            ("audio=alsa", ArgsError::InvalidValue),
            ("video=usb", ArgsError::InvalidValue),
            ("microphone=on", ArgsError::UnknownKey),
            ("audio", ArgsError::MissingValue),
            ("audio=", ArgsError::MissingValue),
            ("selftest=maybe", ArgsError::InvalidValue),
            ("pcm_ms=5", ArgsError::InvalidValue),
            ("pcm_ms=5001", ArgsError::InvalidValue),
            ("pcm_ms=12x", ArgsError::InvalidValue),
            ("frames=0", ArgsError::InvalidValue),
            ("frames=1001", ArgsError::InvalidValue),
            ("wav_kb=4", ArgsError::InvalidValue),
            ("wav_kb=2048", ArgsError::InvalidValue),
        ];
        for (input, expected) in cases {
            assert_eq!(CaptureArgs::parse(input).unwrap_err(), expected, "{input}");
        }
        let long = "a".repeat(MAX_ARGS_LEN + 1);
        assert_eq!(CaptureArgs::parse(&long).unwrap_err(), ArgsError::TooLong);
    }

    #[test]
    fn parse_failure_never_partially_enables() {
        // A malformed tail must not leave earlier keys applied.
        assert!(CaptureArgs::parse("audio=virtual,video=virtual,bogus=1").is_err());
    }
}
