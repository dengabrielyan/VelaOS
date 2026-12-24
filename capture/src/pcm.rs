//! PCM capture: native WAV recording, bounded buffers, a deterministic
//! synthetic PCM source and the audio-controller trait the kernel adapter
//! implements over the audio driver.
//!
//! Everything starts inactive. `AudioCaptureSession::start` is the only way to
//! enable a controller and `stop` always calls through to release it.

use crate::sine_table::SINE_TABLE;
use crate::state::{CaptureError, LinkState, PcmFormat, SourceKind, Verification};

/// Size of the canonical PCM WAV header.
pub const WAV_HEADER_LEN: usize = 44;
/// Default synthetic tone frequency.
pub const SYNTH_FREQ_HZ: u32 = 440;
/// Default synthetic tone amplitude (16-bit full scale is 32767).
pub const SYNTH_AMPLITUDE: i32 = 12_000;
/// Largest block `AudioCaptureSession` reads from a controller in one call.
pub const MAX_PCM_BLOCK: usize = 4096;

/// Standard IEEE 802.3 CRC-32 (bitwise, no table) used to fingerprint WAV
/// recordings in diagnostics and tests.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn put_u16_le(dst: &mut [u8], value: u16) {
    dst[..2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32_le(dst: &mut [u8], value: u32) {
    dst[..4].copy_from_slice(&value.to_le_bytes());
}

/// Write the 44-byte RIFF/WAVE PCM header for `format` and `data_len` bytes of
/// sample data into the start of `out`.
pub fn write_wav_header(
    out: &mut [u8],
    format: PcmFormat,
    data_len: u32,
) -> Result<(), CaptureError> {
    format.validate()?;
    if out.len() < WAV_HEADER_LEN {
        return Err(CaptureError::BufferTooSmall);
    }
    let block_align = format.frame_bytes() as u16;
    let byte_rate = format.bytes_per_second();
    out[..4].copy_from_slice(b"RIFF");
    put_u32_le(&mut out[4..8], 36u32.saturating_add(data_len));
    out[8..12].copy_from_slice(b"WAVE");
    out[12..16].copy_from_slice(b"fmt ");
    put_u32_le(&mut out[16..20], 16);
    put_u16_le(&mut out[20..22], 1); // PCM
    put_u16_le(&mut out[22..24], format.channels);
    put_u32_le(&mut out[24..28], format.sample_rate);
    put_u32_le(&mut out[28..32], byte_rate);
    put_u16_le(&mut out[32..34], block_align);
    put_u16_le(&mut out[34..36], format.bits);
    out[36..40].copy_from_slice(b"data");
    put_u32_le(&mut out[40..44], data_len);
    Ok(())
}

/// Details of a recorded WAV in the caller's buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WavSummary {
    /// Bytes of the complete RIFF/WAVE file (header + sample data).
    pub total_bytes: usize,
    /// Sample bytes after the header.
    pub data_bytes: usize,
    /// Complete sample frames stored.
    pub frames: u64,
    /// Bytes offered by the source that did not fit (including partial frames).
    pub overflow_bytes: u64,
    /// Recording format.
    pub format: PcmFormat,
    /// CRC-32 of the complete WAV bytes currently in the buffer.
    pub crc32: u32,
}

/// Records PCM into a caller-provided WAV buffer. No allocation, no hidden
/// copy: the finalized file stays in the caller's slice so it can be handed to
/// a filesystem or inspected in place.
pub struct WavRecorder<'a> {
    buffer: &'a mut [u8],
    format: PcmFormat,
    data_len: usize,
    overflow: u64,
    finalized: bool,
}

impl<'a> WavRecorder<'a> {
    /// Prepare `buffer` as a WAV file for `format`. At least one sample frame
    /// of data space is required after the 44-byte header.
    pub fn new(buffer: &'a mut [u8], format: PcmFormat) -> Result<Self, CaptureError> {
        format.validate()?;
        if buffer.len() < WAV_HEADER_LEN + format.frame_bytes() {
            return Err(CaptureError::BufferTooSmall);
        }
        if buffer.len() - WAV_HEADER_LEN > u32::MAX as usize {
            return Err(CaptureError::BufferTooSmall);
        }
        write_wav_header(buffer, format, 0)?;
        Ok(Self {
            buffer,
            format,
            data_len: 0,
            overflow: 0,
            finalized: false,
        })
    }

    /// Append PCM bytes. Only whole sample frames are stored; the returned
    /// value is the number of accepted bytes. Anything that does not fit is
    /// counted in `overflow_bytes` and never overwrites earlier audio.
    pub fn push(&mut self, pcm: &[u8]) -> usize {
        if self.finalized {
            return 0;
        }
        let frame = self.format.frame_bytes();
        let capacity = self.buffer.len() - WAV_HEADER_LEN;
        let room_frames = (capacity - self.data_len) / frame;
        let wanted_frames = pcm.len() / frame;
        let take_frames = room_frames.min(wanted_frames);
        let take = take_frames * frame;
        let start = WAV_HEADER_LEN + self.data_len;
        self.buffer[start..start + take].copy_from_slice(&pcm[..take]);
        self.data_len += take;
        self.overflow += (pcm.len() - take) as u64;
        self.patch_sizes();
        take
    }

    fn patch_sizes(&mut self) {
        put_u32_le(&mut self.buffer[4..8], 36u32.saturating_add(self.data_len as u32));
        put_u32_le(&mut self.buffer[40..44], self.data_len as u32);
    }

    /// Seal the WAV, patch both size fields and compute its fingerprint.
    /// Idempotent.
    pub fn finalize(&mut self) -> WavSummary {
        self.patch_sizes();
        self.finalized = true;
        self.summary()
    }

    /// Current summary (the header is always patched after every push, so the
    /// bytes returned by `wav_bytes` are a valid WAV even before `finalize`).
    pub fn summary(&self) -> WavSummary {
        let total_bytes = WAV_HEADER_LEN + self.data_len;
        WavSummary {
            total_bytes,
            data_bytes: self.data_len,
            frames: (self.data_len / self.format.frame_bytes()) as u64,
            overflow_bytes: self.overflow,
            format: self.format,
            crc32: crc32(&self.buffer[..total_bytes]),
        }
    }

    /// The valid WAV bytes in the caller's buffer.
    pub fn wav_bytes(&self) -> &[u8] {
        &self.buffer[..WAV_HEADER_LEN + self.data_len]
    }

    /// Recording format.
    pub fn format(&self) -> PcmFormat {
        self.format
    }

    /// Sample bytes stored so far.
    pub fn data_bytes(&self) -> usize {
        self.data_len
    }
}

/// Bounded FIFO for PCM bytes between a controller and a recorder. Overflow
/// drops the newest bytes and counts them.
pub struct PcmRing<'a> {
    buffer: &'a mut [u8],
    head: usize,
    len: usize,
    dropped: u64,
}

impl<'a> PcmRing<'a> {
    /// Wrap `buffer` as a byte ring.
    pub fn new(buffer: &'a mut [u8]) -> Self {
        Self {
            buffer,
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    /// Capacity in bytes.
    pub fn capacity(&self) -> usize {
        self.buffer.len()
    }

    /// Stored bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the ring is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes dropped because the ring was full.
    pub fn dropped_bytes(&self) -> u64 {
        self.dropped
    }

    /// Push as many bytes as fit; returns accepted count.
    pub fn push(&mut self, data: &[u8]) -> usize {
        let cap = self.buffer.len();
        if cap == 0 {
            self.dropped += data.len() as u64;
            return 0;
        }
        let take = data.len().min(cap - self.len);
        let tail = (self.head + self.len) % cap;
        let first = take.min(cap - tail);
        self.buffer[tail..tail + first].copy_from_slice(&data[..first]);
        if take > first {
            self.buffer[..take - first].copy_from_slice(&data[first..take]);
        }
        self.len += take;
        self.dropped += (data.len() - take) as u64;
        take
    }

    /// Pop up to `out.len()` oldest bytes; returns bytes written.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let cap = self.buffer.len();
        if cap == 0 || self.len == 0 || out.is_empty() {
            return 0;
        }
        let take = out.len().min(self.len);
        let first = take.min(cap - self.head);
        out[..first].copy_from_slice(&self.buffer[self.head..self.head + first]);
        if take > first {
            out[first..take].copy_from_slice(&self.buffer[..take - first]);
        }
        self.head = (self.head + take) % cap;
        self.len -= take;
        take
    }

    /// Drop all stored bytes (the overflow counter is kept).
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

/// Deterministic 16-bit PCM generator: a sine tone from a 256-entry table,
/// identical on host and in the kernel, no floating point.
#[derive(Clone)]
pub struct SyntheticPcmSource {
    format: PcmFormat,
    amplitude: i32,
    phase: u32,
    phase_step: u32,
    frames: u64,
}

impl SyntheticPcmSource {
    /// Create a tone generator for `format`.
    pub fn sine(format: PcmFormat, freq_hz: u32, amplitude: i32) -> Self {
        let rate = format.sample_rate.max(1) as u64;
        let step = ((freq_hz as u64) << 32) / rate;
        Self {
            format,
            amplitude: amplitude.clamp(0, 32_767),
            phase: 0,
            phase_step: step as u32,
            frames: 0,
        }
    }

    /// Restart the waveform from phase zero.
    pub fn reset(&mut self) {
        self.phase = 0;
        self.frames = 0;
    }

    /// Next mono sample value (same value for every channel of the frame).
    pub fn next_sample(&mut self) -> i16 {
        let index = (self.phase >> 24) as usize;
        let value = ((SINE_TABLE[index] as i32) * self.amplitude) >> 15;
        self.phase = self.phase.wrapping_add(self.phase_step);
        self.frames += 1;
        value as i16
    }

    /// Fill `out` with interleaved little-endian 16-bit samples. Only whole
    /// frames are written; returns the number of bytes filled.
    pub fn fill_bytes(&mut self, out: &mut [u8]) -> usize {
        let frame = self.format.frame_bytes();
        let whole = out.len() - out.len() % frame;
        let mut offset = 0;
        while offset < whole {
            let sample = self.next_sample().to_le_bytes();
            for _ in 0..self.format.channels {
                out[offset..offset + 2].copy_from_slice(&sample);
                offset += 2;
            }
        }
        whole
    }

    /// Sample frames generated since creation/reset.
    pub fn frames_generated(&self) -> u64 {
        self.frames
    }

    /// Format produced by this source.
    pub fn format(&self) -> PcmFormat {
        self.format
    }
}

/// Static description of an audio capture controller.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AudioCaptureInfo {
    /// Real device or synthetic source.
    pub source: SourceKind,
    /// Verification level that may be claimed for this link.
    pub verification: Verification,
    /// Native PCM format of the controller.
    pub format: PcmFormat,
    /// Largest block a single `read_pcm` can return.
    pub max_block_bytes: usize,
    /// Short ASCII label for diagnostics.
    pub label: &'static str,
}

/// Agreement with the audio controller: the audio side owns the HDA/DAC/ADC
/// path, capture owns recording policy. The input path is off until
/// `start_capture`, `read_pcm` never blocks and `stop_capture` releases DMA,
/// ring buffers and interrupts and is idempotent.
pub trait AudioCaptureController {
    /// Describe the controller and the verification level it can claim.
    fn info(&self) -> AudioCaptureInfo;
    /// Current link state.
    fn state(&self) -> LinkState;
    /// Explicit enable: power up the input path and start producing PCM.
    fn start_capture(&mut self, format: PcmFormat) -> Result<(), CaptureError>;
    /// Non-blocking read of one PCM block; `Ok(0)` means no data pending.
    fn read_pcm(&mut self, out: &mut [u8]) -> Result<usize, CaptureError>;
    /// Stop streaming and release all input resources. Idempotent.
    fn stop_capture(&mut self) -> Result<(), CaptureError>;
}

/// Synthetic PCM controller used for virtual tests and as the reference
/// implementation of [`AudioCaptureController`].
pub struct VirtualPcmController {
    source: SyntheticPcmSource,
    format: PcmFormat,
    state: LinkState,
    block_frames: u32,
    blocks_delivered: u64,
    read_attempts: u64,
    start_count: u32,
    stop_count: u32,
    fault_after_blocks: Option<u64>,
}

impl VirtualPcmController {
    /// Create an idle controller that will deliver 440 Hz sine blocks.
    pub fn new(format: PcmFormat) -> Self {
        Self {
            source: SyntheticPcmSource::sine(format, SYNTH_FREQ_HZ, SYNTH_AMPLITUDE),
            format,
            state: LinkState::Idle,
            block_frames: 480,
            blocks_delivered: 0,
            read_attempts: 0,
            start_count: 0,
            stop_count: 0,
            fault_after_blocks: None,
        }
    }

    /// Override how many sample frames one `read_pcm` call returns (default
    /// 480 = 10 ms at 48 kHz).
    pub fn with_block_frames(mut self, frames: u32) -> Self {
        self.block_frames = frames.max(1);
        self
    }

    /// Test hook: make the link fail with `Transport` after `blocks` reads.
    pub fn inject_fault_after(&mut self, blocks: u64) {
        self.fault_after_blocks = Some(blocks);
    }

    /// Blocks actually returned since the last start.
    pub fn blocks_delivered(&self) -> u64 {
        self.blocks_delivered
    }

    /// Number of `read_pcm` calls made while streaming.
    pub fn read_attempts(&self) -> u64 {
        self.read_attempts
    }

    /// Number of successful start transitions.
    pub fn start_count(&self) -> u32 {
        self.start_count
    }

    /// Number of stop transitions from Streaming/Error to Idle.
    pub fn stop_count(&self) -> u32 {
        self.stop_count
    }
}

impl AudioCaptureController for VirtualPcmController {
    fn info(&self) -> AudioCaptureInfo {
        AudioCaptureInfo {
            source: SourceKind::Virtual,
            verification: Verification::TransportVerified,
            format: self.format,
            max_block_bytes: self.block_frames as usize * self.format.frame_bytes(),
            label: "synthetic pcm sine 440hz",
        }
    }

    fn state(&self) -> LinkState {
        self.state
    }

    fn start_capture(&mut self, format: PcmFormat) -> Result<(), CaptureError> {
        format.validate()?;
        if self.state == LinkState::Streaming {
            return Err(CaptureError::AlreadyActive);
        }
        self.format = format;
        self.source = SyntheticPcmSource::sine(format, SYNTH_FREQ_HZ, SYNTH_AMPLITUDE);
        self.blocks_delivered = 0;
        self.read_attempts = 0;
        self.state = LinkState::Streaming;
        self.start_count += 1;
        Ok(())
    }

    fn read_pcm(&mut self, out: &mut [u8]) -> Result<usize, CaptureError> {
        if self.state != LinkState::Streaming {
            return Err(CaptureError::NotActive);
        }
        self.read_attempts += 1;
        if let Some(limit) = self.fault_after_blocks
            && self.blocks_delivered >= limit
        {
            self.state = LinkState::Error;
            return Err(CaptureError::Transport);
        }
        let frame = self.format.frame_bytes();
        let frames = (out.len() / frame).min(self.block_frames as usize);
        if frames == 0 {
            return Err(CaptureError::BufferTooSmall);
        }
        let bytes = self.source.fill_bytes(&mut out[..frames * frame]);
        self.blocks_delivered += 1;
        Ok(bytes)
    }

    fn stop_capture(&mut self) -> Result<(), CaptureError> {
        if matches!(self.state, LinkState::Streaming | LinkState::Error) {
            self.state = LinkState::Idle;
            self.stop_count += 1;
        }
        Ok(())
    }
}

/// Recording session around an [`AudioCaptureController`]: explicit start,
/// bounded polling into a [`WavRecorder`], guaranteed stop/release.
pub struct AudioCaptureSession<'a, C: AudioCaptureController> {
    controller: C,
    recorder: Option<WavRecorder<'a>>,
    scratch: [u8; MAX_PCM_BLOCK],
    blocks: u64,
    accepted_bytes: u64,
    polls: u64,
    last_summary: Option<WavSummary>,
    last_error: Option<CaptureError>,
}

impl<'a, C: AudioCaptureController> AudioCaptureSession<'a, C> {
    /// Wrap an existing controller. Nothing is started and the controller is
    /// not touched until `start` is called explicitly.
    pub fn new(controller: C) -> Self {
        Self {
            controller,
            recorder: None,
            scratch: [0; MAX_PCM_BLOCK],
            blocks: 0,
            accepted_bytes: 0,
            polls: 0,
            last_summary: None,
            last_error: None,
        }
    }

    /// The underlying controller (for diagnostics in adapters/tests).
    pub fn controller(&self) -> &C {
        &self.controller
    }

    /// Explicit enable: start the controller and begin writing a WAV into
    /// `buffer`. Buffer capacity is checked before the controller is touched.
    pub fn start(
        &mut self,
        format: PcmFormat,
        buffer: &'a mut [u8],
    ) -> Result<(), CaptureError> {
        if self.recorder.is_some() {
            return Err(CaptureError::AlreadyActive);
        }
        format.validate()?;
        if buffer.len() < WAV_HEADER_LEN + format.frame_bytes() {
            return Err(CaptureError::BufferTooSmall);
        }
        self.controller.start_capture(format)?;
        match WavRecorder::new(buffer, format) {
            Ok(recorder) => {
                self.recorder = Some(recorder);
                self.blocks = 0;
                self.accepted_bytes = 0;
                self.polls = 0;
                self.last_summary = None;
                self.last_error = None;
                Ok(())
            }
            Err(error) => {
                let _ = self.controller.stop_capture();
                Err(error)
            }
        }
    }

    /// Whether recording is active. This is also the visible microphone
    /// indicator value.
    pub fn is_recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Pull one block from the controller and append it to the WAV. Returns
    /// the accepted bytes; before `start` this is `Ok(0)` and the controller
    /// is never called.
    pub fn poll(&mut self) -> Result<usize, CaptureError> {
        if self.recorder.is_none() {
            return Ok(0);
        }
        self.polls += 1;
        let Self {
            controller,
            recorder,
            scratch,
            blocks,
            accepted_bytes,
            last_summary,
            last_error,
            ..
        } = self;
        let read = match controller.read_pcm(scratch) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = controller.stop_capture();
                if let Some(mut rec) = recorder.take() {
                    *last_summary = Some(rec.finalize());
                }
                *last_error = Some(error);
                return Err(error);
            }
        };
        if read == 0 {
            return Ok(0);
        }
        let read = read.min(scratch.len());
        let Some(rec) = recorder.as_mut() else {
            return Ok(0);
        };
        let accepted = rec.push(&scratch[..read]);
        *blocks += 1;
        *accepted_bytes += accepted as u64;
        Ok(accepted)
    }

    /// Poll at most `max_blocks` times until the controller has no data or an
    /// error occurs. Returns total accepted bytes.
    pub fn drain(&mut self, max_blocks: usize) -> Result<usize, CaptureError> {
        let mut total = 0usize;
        for _ in 0..max_blocks {
            let accepted = self.poll()?;
            total += accepted;
            if accepted == 0 {
                break;
            }
        }
        Ok(total)
    }

    /// Stop recording and release the controller. Returns the finalized WAV
    /// summary when a recording was active. Safe to call repeatedly.
    pub fn stop(&mut self) -> Result<Option<WavSummary>, CaptureError> {
        if let Some(mut recorder) = self.recorder.take() {
            self.last_summary = Some(recorder.finalize());
        }
        match self.controller.stop_capture() {
            Ok(()) => Ok(self.last_summary),
            Err(error) => {
                self.last_error = Some(error);
                Err(error)
            }
        }
    }

    /// Summary of the active or most recent recording.
    pub fn last_summary(&self) -> Option<WavSummary> {
        match self.recorder.as_ref() {
            Some(recorder) => Some(recorder.summary()),
            None => self.last_summary,
        }
    }

    /// Blocks accepted into the WAV during the current/last recording.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// Accepted sample bytes during the current/last recording.
    pub fn accepted_bytes(&self) -> u64 {
        self.accepted_bytes
    }

    /// Number of `poll` calls while recording.
    pub fn polls(&self) -> u64 {
        self.polls
    }

    /// Last error reported by the controller.
    pub fn last_error(&self) -> Option<CaptureError> {
        self.last_error
    }

    /// Bytes of the active WAV (header included), or empty when idle.
    pub fn wav_bytes(&self) -> &[u8] {
        match self.recorder.as_ref() {
            Some(recorder) => recorder.wav_bytes(),
            None => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn wav_header_is_canonical_cd_pcm() {
        let mut header = [0u8; WAV_HEADER_LEN];
        write_wav_header(&mut header, PcmFormat::CD, 1920).unwrap();
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 36 + 1920);
        assert_eq!(&header[8..12], b"WAVE");
        assert_eq!(&header[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(header[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(header[22..24].try_into().unwrap()), 2);
        assert_eq!(u32::from_le_bytes(header[24..28].try_into().unwrap()), 48_000);
        assert_eq!(u32::from_le_bytes(header[28..32].try_into().unwrap()), 192_000);
        assert_eq!(u16::from_le_bytes(header[32..34].try_into().unwrap()), 4);
        assert_eq!(u16::from_le_bytes(header[34..36].try_into().unwrap()), 16);
        assert_eq!(&header[36..40], b"data");
        assert_eq!(u32::from_le_bytes(header[40..44].try_into().unwrap()), 1920);
    }

    #[test]
    fn wav_recorder_rejects_short_and_invalid_format() {
        let mut small = [0u8; 47];
        assert_eq!(
            WavRecorder::new(&mut small, PcmFormat::CD).err().unwrap(),
            CaptureError::BufferTooSmall
        );
        let mut ok = [0u8; 64];
        let bad = PcmFormat {
            bits: 24,
            ..PcmFormat::CD
        };
        assert_eq!(WavRecorder::new(&mut ok, bad).err().unwrap(), CaptureError::InvalidFormat);
        assert_eq!(PcmFormat::CD.frame_bytes(), 4);
        assert_eq!(PcmFormat::VOICE.frame_bytes(), 2);
    }

    #[test]
    fn wav_recorder_stores_whole_frames_and_counts_overflow() {
        let mut buffer = vec![0u8; WAV_HEADER_LEN + 8];
        let mut recorder = WavRecorder::new(&mut buffer, PcmFormat::CD).unwrap();
        let block = [0x11u8; 12];
        assert_eq!(recorder.push(&block), 8);
        assert_eq!(recorder.push(&block), 0);
        let summary = recorder.finalize();
        assert_eq!(summary.data_bytes, 8);
        assert_eq!(summary.frames, 2);
        assert_eq!(summary.overflow_bytes, 16);
        assert_eq!(summary.total_bytes, 52);
        let wav = recorder.wav_bytes();
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 44);
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 8);
        assert_eq!(&wav[44..52], &[0x11; 8]);
        // finalize is idempotent and a finalized recorder accepts nothing.
        let again = recorder.finalize();
        assert_eq!(again, summary);
        assert_eq!(recorder.push(&block), 0);
    }

    #[test]
    fn wav_recorder_truncates_partial_frames() {
        let mut buffer = vec![0u8; WAV_HEADER_LEN + 64];
        let mut recorder = WavRecorder::new(&mut buffer, PcmFormat::VOICE).unwrap();
        assert_eq!(recorder.push(&[1, 2, 3]), 2);
        let s = recorder.summary();
        assert_eq!(s.data_bytes, 2);
        assert_eq!(s.overflow_bytes, 1);
    }

    #[test]
    fn pcm_ring_fifo_wraps_and_counts_overflow() {
        let mut backing = [0u8; 8];
        let mut ring = PcmRing::new(&mut backing);
        assert_eq!(ring.push(&[1, 2, 3, 4, 5]), 5);
        let mut out = [0u8; 3];
        assert_eq!(ring.pop(&mut out), 3);
        assert_eq!(out, [1, 2, 3]);
        assert_eq!(ring.push(&[6, 7, 8, 9, 10, 11, 12]), 6);
        assert_eq!(ring.dropped_bytes(), 1);
        let mut out = [0u8; 16];
        assert_eq!(ring.pop(&mut out), 8);
        assert_eq!(&out[..8], &[4, 5, 6, 7, 8, 9, 10, 11]);
        assert!(ring.is_empty());
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.capacity(), 8);
    }

    #[test]
    fn pcm_ring_zero_capacity_drops_everything() {
        let mut backing = [0u8; 0];
        let mut ring = PcmRing::new(&mut backing);
        assert_eq!(ring.push(&[1, 2, 3]), 0);
        assert_eq!(ring.dropped_bytes(), 3);
        let mut out = [0u8; 4];
        assert_eq!(ring.pop(&mut out), 0);
    }

    #[test]
    fn synthetic_source_is_deterministic_and_stereo_duplicates_mono() {
        let mut a = SyntheticPcmSource::sine(PcmFormat::CD, SYNTH_FREQ_HZ, SYNTH_AMPLITUDE);
        let mut b = SyntheticPcmSource::sine(PcmFormat::CD, SYNTH_FREQ_HZ, SYNTH_AMPLITUDE);
        let mut out_a = [0u8; 1920];
        let mut out_b = [0u8; 1920];
        assert_eq!(a.fill_bytes(&mut out_a), 1920);
        assert_eq!(b.fill_bytes(&mut out_b), 1920);
        assert_eq!(out_a, out_b);
        assert_eq!(a.frames_generated(), 480);
        // First sample is zero, the next frame's first sample is positive
        // (440 Hz rising). Both channels of a frame carry the same value.
        assert_eq!(i16::from_le_bytes(out_a[0..2].try_into().unwrap()), 0);
        assert_eq!(i16::from_le_bytes(out_a[2..4].try_into().unwrap()), 0);
        assert!(i16::from_le_bytes(out_a[4..6].try_into().unwrap()) > 0);
        assert_eq!(&out_a[4..6], &out_a[6..8]);
        // Peak never exceeds the configured amplitude.
        let peak = out_a
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap();
        assert!(peak <= SYNTH_AMPLITUDE as u16);
        assert!(peak > 10_000);
    }

    #[test]
    fn synthetic_source_mono_and_non_cd_rate() {
        let format = PcmFormat {
            sample_rate: 16_000,
            channels: 1,
            bits: 16,
        };
        let mut s = SyntheticPcmSource::sine(format, 1000, 20_000);
        let mut out = [0u8; 33];
        assert_eq!(s.fill_bytes(&mut out), 32); // one frame left untouched
        assert_eq!(s.frames_generated(), 16);
        assert_eq!(i16::from_le_bytes(out[0..2].try_into().unwrap()), 0);
        // 1 kHz at 16 kHz is 16 samples per cycle.
        assert!(i16::from_le_bytes(out[8..10].try_into().unwrap()) > 19_000);
    }

    #[test]
    fn virtual_controller_lifecycle_and_fault() {
        let mut c = VirtualPcmController::new(PcmFormat::CD);
        assert_eq!(c.state(), LinkState::Idle);
        let mut block = [0u8; 4096];
        assert_eq!(c.read_pcm(&mut block).unwrap_err(), CaptureError::NotActive);
        assert_eq!(c.read_attempts(), 0);
        c.start_capture(PcmFormat::CD).unwrap();
        assert_eq!(c.state(), LinkState::Streaming);
        assert_eq!(c.start_capture(PcmFormat::CD).unwrap_err(), CaptureError::AlreadyActive);
        assert_eq!(c.read_pcm(&mut block).unwrap(), 1920);
        assert_eq!(c.info().source, SourceKind::Virtual);
        assert_eq!(c.info().verification, Verification::TransportVerified);
        c.stop_capture().unwrap();
        assert_eq!(c.stop_capture().unwrap(), ());
        assert_eq!(c.state(), LinkState::Idle);
        assert_eq!(c.start_count(), 1);
        assert_eq!(c.stop_count(), 1);

        let mut faulty = VirtualPcmController::new(PcmFormat::CD);
        faulty.inject_fault_after(1);
        faulty.start_capture(PcmFormat::CD).unwrap();
        assert_eq!(faulty.read_pcm(&mut block).unwrap(), 1920);
        assert_eq!(faulty.read_pcm(&mut block).unwrap_err(), CaptureError::Transport);
        assert_eq!(faulty.state(), LinkState::Error);
        faulty.stop_capture().unwrap();
        assert_eq!(faulty.state(), LinkState::Idle);
        assert_eq!(faulty.stop_count(), 1);
    }

    #[test]
    fn virtual_controller_rejects_bad_format_and_small_buffer() {
        let mut c = VirtualPcmController::new(PcmFormat::CD);
        let bad = PcmFormat {
            sample_rate: 48_000,
            channels: 3,
            bits: 16,
        };
        assert_eq!(c.start_capture(bad).unwrap_err(), CaptureError::InvalidFormat);
        assert_eq!(c.start_count(), 0);
        c.start_capture(PcmFormat::CD).unwrap();
        let mut tiny = [0u8; 3];
        assert_eq!(c.read_pcm(&mut tiny).unwrap_err(), CaptureError::BufferTooSmall);
    }

    #[test]
    fn audio_session_starts_off_and_never_touches_controller_before_start() {
        let controller = VirtualPcmController::new(PcmFormat::CD);
        let mut session = AudioCaptureSession::new(controller);
        assert!(!session.is_recording());
        assert_eq!(session.poll().unwrap(), 0);
        assert_eq!(session.drain(4).unwrap(), 0);
        assert_eq!(session.stop().unwrap(), None);
        let c = session.controller();
        assert_eq!(c.read_attempts(), 0);
        assert_eq!(c.start_count(), 0);
        assert_eq!(c.stop_count(), 0);
        assert_eq!(c.blocks_delivered(), 0);
        assert_eq!(c.state(), LinkState::Idle);
        assert!(session.wav_bytes().is_empty());
    }

    #[test]
    fn audio_session_records_expected_wav_and_releases() {
        let mut buffer = vec![0u8; 64 * 1024];
        let controller = VirtualPcmController::new(PcmFormat::CD);
        let mut session = AudioCaptureSession::new(controller);
        session.start(PcmFormat::CD, &mut buffer).unwrap();
        assert!(session.is_recording());
        assert_eq!(session.controller().state(), LinkState::Streaming);
        // Second explicit start while active is refused.
        let mut other = [0u8; 128];
        assert_eq!(
            session.start(PcmFormat::CD, &mut other).unwrap_err(),
            CaptureError::AlreadyActive
        );
        let total = session.drain(10).unwrap();
        assert_eq!(total, 10 * 1920);
        assert_eq!(session.blocks(), 10);
        assert_eq!(session.accepted_bytes(), 19_200);
        let summary = session.stop().unwrap().unwrap();
        assert_eq!(summary.total_bytes, 44 + 19_200);
        assert_eq!(summary.frames, 4800);
        assert_eq!(summary.overflow_bytes, 0);
        assert_eq!(summary.format, PcmFormat::CD);
        assert!(!session.is_recording());
        assert_eq!(session.controller().state(), LinkState::Idle);
        assert_eq!(session.controller().stop_count(), 1);
        // Polling/stopping again after stop is harmless and never reads again.
        let reads = session.controller().read_attempts();
        assert_eq!(session.poll().unwrap(), 0);
        assert_eq!(session.stop().unwrap().unwrap(), summary);
        assert_eq!(session.controller().read_attempts(), reads);
        assert_eq!(session.controller().stop_count(), 1);
        // The session borrows the buffer for its lifetime; once dropped the
        // finalized bytes are visible in the caller's buffer.
        drop(session);
        assert_eq!(&buffer[0..4], b"RIFF");
        assert_eq!(&buffer[8..12], b"WAVE");
        assert_eq!(
            u32::from_le_bytes(buffer[40..44].try_into().unwrap()),
            19_200
        );
        assert_eq!(crc32(&buffer[..summary.total_bytes]), summary.crc32);
    }

    #[test]
    fn audio_session_overflow_is_bounded_and_finalized() {
        let mut buffer = vec![0u8; WAV_HEADER_LEN + 1920];
        let mut session = AudioCaptureSession::new(VirtualPcmController::new(PcmFormat::CD));
        session.start(PcmFormat::CD, &mut buffer).unwrap();
        let total = session.drain(3).unwrap();
        assert_eq!(total, 1920);
        let summary = session.stop().unwrap().unwrap();
        assert_eq!(summary.data_bytes, 1920);
        // drain stops as soon as a block is accepted partially/not at all;
        // the second block was offered and rejected into the overflow count.
        assert_eq!(summary.overflow_bytes, 1920);
        assert_eq!(session.controller().blocks_delivered(), 2);
        assert_eq!(summary.total_bytes, WAV_HEADER_LEN + 1920);
    }

    #[test]
    fn audio_session_buffer_check_happens_before_controller_start() {
        let mut tiny = [0u8; WAV_HEADER_LEN + 2];
        let mut session = AudioCaptureSession::new(VirtualPcmController::new(PcmFormat::CD));
        assert_eq!(
            session.start(PcmFormat::CD, &mut tiny).unwrap_err(),
            CaptureError::BufferTooSmall
        );
        assert_eq!(session.controller().start_count(), 0);
        assert!(!session.is_recording());
    }

    #[test]
    fn audio_session_transport_fault_stops_controller_and_signals_error() {
        let mut buffer = vec![0u8; 16 * 1024];
        let mut controller = VirtualPcmController::new(PcmFormat::CD);
        controller.inject_fault_after(1);
        let mut session = AudioCaptureSession::new(controller);
        session.start(PcmFormat::CD, &mut buffer).unwrap();
        assert_eq!(session.poll().unwrap(), 1920);
        assert_eq!(session.poll().unwrap_err(), CaptureError::Transport);
        assert!(!session.is_recording()); // indicator drops on failure
        assert_eq!(session.controller().state(), LinkState::Idle); // released
        assert_eq!(session.controller().stop_count(), 1);
        assert_eq!(session.last_error(), Some(CaptureError::Transport));
        let summary = session.last_summary().unwrap();
        assert_eq!(summary.data_bytes, 1920);
        assert_eq!(session.poll().unwrap(), 0);
        assert_eq!(session.controller().read_attempts(), 2);
    }
}
