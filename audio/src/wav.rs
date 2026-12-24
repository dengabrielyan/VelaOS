//! Bounded RIFF/WAVE decoding and small integer-generated system tones.

use crate::{PCM_CHANNELS, PCM_MAX_SAMPLES, PCM_SAMPLE_RATE};

/// Errors returned by WAV decoding and tone generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavError {
    /// Input ended before a required header/field.
    Truncated,
    /// RIFF header is absent.
    NotRiff,
    /// WAVE form type is absent.
    NotWave,
    /// No `fmt ` chunk was found.
    MissingFormat,
    /// No `data` chunk was found.
    MissingData,
    /// Only PCM, 16-bit, 48 kHz, mono/stereo input is accepted.
    UnsupportedFormat,
    /// Chunk size or frame count is inconsistent.
    InvalidLayout,
    /// Decoded PCM exceeds the caller's buffer / [`PCM_MAX_SAMPLES`].
    TooLarge,
    /// The data chunk has no complete frame.
    Empty,
    /// Frequency or duration is outside the supported bounded range.
    InvalidTone,
}

/// Decoded WAV properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u8,
    pub bits: u16,
    pub frames: usize,
    /// Interleaved stereo samples written to the output buffer.
    pub output_samples: usize,
}

fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Decode a bounded PCM WAV into interleaved stereo signed 16-bit samples.
///
/// Mono 48 kHz input is duplicated to both channels. The function validates
/// every size before indexing, rejects truncation and leaves trailing output
/// samples untouched.
pub fn decode_wav(bytes: &[u8], out: &mut [i16]) -> Result<WavInfo, WavError> {
    let max_samples = out.len();
    decode_wav_into(bytes, max_samples, |index, sample| out[index] = sample)
}

/// Decode a bounded PCM WAV and emit each interleaved stereo sample in order.
///
/// The complete header and size checks pass before the first emitted sample.
/// `max_samples` is still bounded by the hard [`PCM_MAX_SAMPLES`] cap.
pub fn decode_wav_into<F: FnMut(usize, i16)>(
    bytes: &[u8],
    max_samples: usize,
    mut emit: F,
) -> Result<WavInfo, WavError> {
    if bytes.len() < 12 {
        return Err(WavError::Truncated);
    }
    if &bytes[0..4] != b"RIFF" {
        return Err(WavError::NotRiff);
    }
    let riff_size = le_u32(bytes, 4).ok_or(WavError::Truncated)? as usize;
    let riff_end = riff_size
        .checked_add(8)
        .filter(|end| *end <= bytes.len() && *end >= 12)
        .ok_or(WavError::Truncated)?;
    if &bytes[8..12] != b"WAVE" {
        return Err(WavError::NotWave);
    }

    let mut pos = 12usize;
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<(usize, usize)> = None;

    while pos < riff_end {
        if pos + 8 > riff_end {
            return Err(WavError::Truncated);
        }
        let id = &bytes[pos..pos + 4];
        let size = le_u32(bytes, pos + 4).ok_or(WavError::Truncated)? as usize;
        let payload = pos + 8;
        let end = payload
            .checked_add(size)
            .filter(|end| *end <= riff_end)
            .ok_or(WavError::Truncated)?;

        if id == b"fmt " {
            if size < 16 {
                return Err(WavError::InvalidLayout);
            }
            let audio_format = le_u16(bytes, payload).ok_or(WavError::Truncated)?;
            let channels = le_u16(bytes, payload + 2).ok_or(WavError::Truncated)?;
            let sample_rate = le_u32(bytes, payload + 4).ok_or(WavError::Truncated)?;
            let byte_rate = le_u32(bytes, payload + 8).ok_or(WavError::Truncated)?;
            let block_align = le_u16(bytes, payload + 12).ok_or(WavError::Truncated)?;
            let bits = le_u16(bytes, payload + 14).ok_or(WavError::Truncated)?;
            if audio_format != 1
                || !(channels == 1 || channels == 2)
                || sample_rate != PCM_SAMPLE_RATE
                || bits != 16
                || block_align != channels * 2
                || byte_rate != sample_rate * block_align as u32
            {
                return Err(WavError::UnsupportedFormat);
            }
            format = Some((channels, bits, sample_rate, block_align));
        } else if id == b"data" && data.is_none() {
            data = Some((payload, size));
        }

        let mut next = end;
        if size & 1 != 0 && next < riff_end {
            next = next.checked_add(1).ok_or(WavError::Truncated)?;
            if next > riff_end {
                return Err(WavError::Truncated);
            }
        }
        pos = next;
        if format.is_some() && data.is_some() {
            break;
        }
    }

    let (channels, bits, sample_rate, block_align) = format.ok_or(WavError::MissingFormat)?;
    let (data_start, data_len) = data.ok_or(WavError::MissingData)?;
    if data_len == 0 {
        return Err(WavError::Empty);
    }
    if data_len % block_align as usize != 0 {
        return Err(WavError::InvalidLayout);
    }
    let frames = data_len / block_align as usize;
    let output_samples = frames.checked_mul(PCM_CHANNELS).ok_or(WavError::TooLarge)?;
    if output_samples > max_samples || output_samples > PCM_MAX_SAMPLES {
        return Err(WavError::TooLarge);
    }

    let mut source = data_start;
    let mut target = 0usize;
    for _ in 0..frames {
        let left_bytes = bytes.get(source..source + 2).ok_or(WavError::Truncated)?;
        let left = i16::from_le_bytes([left_bytes[0], left_bytes[1]]);
        let right = if channels == 2 {
            let right_bytes = bytes
                .get(source + 2..source + 4)
                .ok_or(WavError::Truncated)?;
            i16::from_le_bytes([right_bytes[0], right_bytes[1]])
        } else {
            left
        };
        emit(target, left);
        emit(target + 1, right);
        target += 2;
        source += block_align as usize;
    }

    Ok(WavInfo {
        sample_rate,
        channels: channels as u8,
        bits,
        frames,
        output_samples,
    })
}

fn saturation(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn render_segment_into<F: FnMut(i16)>(
    frequency_hz: u32,
    frames: usize,
    amplitude: i32,
    mut emit: F,
) {
    let step = ((frequency_hz as u64) << 32) / PCM_SAMPLE_RATE as u64;
    let mut phase = 0u32;
    let fade = (frames / 8)
        .min((PCM_SAMPLE_RATE as usize * 10) / 1000)
        .max(1);

    for frame in 0..frames {
        phase = phase.wrapping_add(step as u32);
        let rising = (phase >> 16) as i32;
        let triangle = if rising < 32768 {
            rising
        } else {
            65535 - rising
        };
        let centered = triangle - 16384;
        let mut gain = amplitude;
        if frame < fade {
            gain = gain * frame as i32 / fade as i32;
        } else if frame + fade >= frames {
            gain = gain * (frames - frame) as i32 / fade as i32;
        }
        let sample = saturation(centered * gain / 16384);
        emit(sample);
        emit(sample);
    }
}

/// Generate a single stereo triangle tone into `out`.
///
/// Frequency is bounded to `1..=12_000` Hz and the complete tone must fit in
/// `out`. The source amplitude is deliberately moderate so a 100 % software
/// setting is never full-scale clipping.
pub fn generate_tone(
    out: &mut [i16],
    frequency_hz: u32,
    duration_ms: u16,
) -> Result<usize, WavError> {
    let max_samples = out.len();
    let mut cursor = 0usize;
    let samples = generate_tone_into(max_samples, frequency_hz, duration_ms, |sample| {
        if cursor < out.len() {
            out[cursor] = sample;
            cursor += 1;
        }
    })?;
    Ok(samples)
}

/// Generate a bounded tone and emit its stereo samples without an intermediate
/// buffer.
pub fn generate_tone_into<F: FnMut(i16)>(
    max_samples: usize,
    frequency_hz: u32,
    duration_ms: u16,
    emit: F,
) -> Result<usize, WavError> {
    if frequency_hz == 0 || frequency_hz > 12_000 || duration_ms == 0 {
        return Err(WavError::InvalidTone);
    }
    let frames = (PCM_SAMPLE_RATE as u64 * duration_ms as u64 / 1000) as usize;
    let samples = frames.checked_mul(PCM_CHANNELS).ok_or(WavError::TooLarge)?;
    if frames == 0 || samples > max_samples || samples > PCM_MAX_SAMPLES {
        return Err(WavError::TooLarge);
    }
    render_segment_into(frequency_hz, frames, 7000, emit);
    Ok(samples)
}

/// Generate the system-notification chime (two short soft tones).
pub fn generate_notification(out: &mut [i16]) -> Result<usize, WavError> {
    let max_samples = out.len();
    let mut cursor = 0usize;
    generate_notification_into(max_samples, |sample| {
        if cursor < out.len() {
            out[cursor] = sample;
            cursor += 1;
        }
    })
}

/// Generate the system-notification chime directly into a sample sink.
pub fn generate_notification_into<F: FnMut(i16)>(
    max_samples: usize,
    mut emit: F,
) -> Result<usize, WavError> {
    const FIRST_FRAMES: usize = (PCM_SAMPLE_RATE as usize * 70) / 1000;
    const SECOND_FRAMES: usize = (PCM_SAMPLE_RATE as usize * 110) / 1000;
    let total = (FIRST_FRAMES + SECOND_FRAMES) * PCM_CHANNELS;
    if total > max_samples || total > PCM_MAX_SAMPLES {
        return Err(WavError::TooLarge);
    }
    render_segment_into(880, FIRST_FRAMES, 6000, &mut emit);
    render_segment_into(1175, SECOND_FRAMES, 6000, &mut emit);
    Ok(total)
}
