//! Deterministic virtual selftest: synthetic PCM through
//! [`AudioCaptureSession`] and recorded JPEG frames through the real UVC class
//! driver, Probe/Commit negotiation and payload assembler over
//! [`VirtualUvcTransport`].
//!
//! It is host-testable and is also called by the kernel adapter when the
//! explicit fw_cfg configuration requests `selftest=1`. Nothing here touches
//! real hardware.

use core::fmt::{self, Write as _};

use crate::args::CaptureArgs;
use crate::jpeg::inspect_jpeg;
use crate::pcm::{
    AudioCaptureController, AudioCaptureSession, VirtualPcmController, WAV_HEADER_LEN,
};
use crate::state::{LinkState, PcmFormat, SourceKind, Verification};
use crate::uvc::{UvcFormatKind, VideoConfig, parse_descriptors};
use crate::uvc_camera::{UvcCamera, VirtualUvcTransport};
use crate::video::{VideoCaptureController, VideoPreviewSession};

const DESCRIPTORS: &[u8] = include_bytes!("../testdata/uvc_descriptors.bin");
const FRAME_A: &[u8] = include_bytes!("../testdata/frame_64x48.jpg");
const FRAME_B: &[u8] = include_bytes!("../testdata/frame_64x48_b.jpg");
static FRAMES: [&[u8]; 2] = [FRAME_A, FRAME_B];

/// Caller-provided buffers for the selftest (no hidden large stack arrays).
pub struct SelftestBuffers<'a> {
    /// WAV recording buffer (header + PCM data).
    pub wav: &'a mut [u8],
    /// Camera frame buffer; must hold the fixture's `dwMaxVideoFrameBufferSize`
    /// (6144 bytes for the recorded 64x48 frame).
    pub frame: &'a mut [u8],
}

/// Result of the virtual selftest. `passed` is true only when every check
/// succeeded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SelftestReport {
    /// True when `failures == 0`.
    pub passed: bool,
    /// Number of checks executed.
    pub checks: u16,
    /// Number of failed checks.
    pub failures: u16,
    /// 10 ms PCM blocks recorded.
    pub pcm_blocks: u64,
    /// Total bytes of the finalized WAV.
    pub wav_bytes: usize,
    /// Sample frames in the finalized WAV.
    pub wav_frames: u64,
    /// CRC-32 of the finalized WAV.
    pub wav_crc32: u32,
    /// Preview frames delivered.
    pub video_frames: u32,
    /// Bytes of the last delivered frame.
    pub video_bytes: usize,
    /// CRC-32 of the last delivered frame.
    pub video_crc32: u32,
    /// Width of validated preview frames.
    pub frame_width: u16,
    /// Height of validated preview frames.
    pub frame_height: u16,
    /// Audio controller start transitions.
    pub audio_starts: u32,
    /// Audio controller stop transitions.
    pub audio_stops: u32,
    /// Video driver start transitions.
    pub video_starts: u32,
    /// Video driver stop transitions.
    pub video_stops: u32,
    /// Payload transfers consumed during preview.
    pub payloads: u64,
    /// Payload transfers that failed to parse.
    pub payload_errors: u64,
}

struct Line {
    bytes: [u8; 160],
    len: usize,
}

impl Line {
    const fn new() -> Self {
        Self {
            bytes: [0; 160],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let take = bytes.len().min(self.bytes.len() - self.len);
        let mut cut = take;
        while cut > 0 && cut < bytes.len() && !s.is_char_boundary(cut) {
            cut -= 1;
        }
        self.bytes[self.len..self.len + cut].copy_from_slice(&bytes[..cut]);
        self.len += cut;
        Ok(())
    }
}

struct Checker<'a> {
    report: &'a mut SelftestReport,
    log: &'a mut dyn FnMut(&str),
}

impl Checker<'_> {
    fn check(&mut self, condition: bool, name: &str) -> bool {
        self.report.checks = self.report.checks.saturating_add(1);
        if !condition {
            self.report.failures = self.report.failures.saturating_add(1);
        }
        let mut line = Line::new();
        let _ = write!(line, "check {}: {}", if condition { "ok" } else { "FAIL" }, name);
        (self.log)(line.as_str());
        condition
    }

    fn note(&mut self, text: &str) {
        (self.log)(text);
    }

    fn note_fmt(&mut self, args: fmt::Arguments<'_>) {
        let mut line = Line::new();
        let _ = line.write_fmt(args);
        (self.log)(line.as_str());
    }
}

/// Run the virtual selftest. `buffers.wav` should be at least
/// `args.wav_kb * 1024` bytes (clamped by the caller); recording is capped to
/// the buffer. Each log line is passed to `log` without a prefix.
pub fn run_virtual(
    args: &CaptureArgs,
    buffers: SelftestBuffers<'_>,
    log: &mut dyn FnMut(&str),
) -> SelftestReport {
    let SelftestBuffers { wav, frame } = buffers;
    let mut report = SelftestReport::default();
    {
        let mut c = Checker {
            report: &mut report,
            log,
        };
        c.note("selftest: virtual links only (synthetic PCM + recorded UVC frames)");

        let topology = match parse_descriptors(DESCRIPTORS) {
            Ok(topology) => {
                c.check(
                    topology.camera_terminal_id == Some(1)
                        && topology.processing_unit_id == Some(2)
                        && topology.vs_interface == Some(1)
                        && topology.vs_streaming_alt == 1
                        && topology.streaming_endpoint.map(|e| e.address) == Some(0x81),
                    "recorded UVC descriptors parsed (camera terminal, processing unit, iso endpoint 0x81)",
                );
                Some(topology)
            }
            Err(_) => {
                c.check(false, "recorded UVC descriptors parsed");
                None
            }
        };

        if let Some(topology) = topology {
            let transport = VirtualUvcTransport::new(&FRAMES, 64, 48);
            let camera = UvcCamera::new(
                transport,
                topology,
                frame,
                SourceKind::Virtual,
                Verification::TransportVerified,
                "virtual uvc camera (recorded jpeg)",
            );
            let mut video = VideoPreviewSession::new(camera);
            let mut audio =
                AudioCaptureSession::new(VirtualPcmController::new(PcmFormat::CD));

            // --- Initial state: everything off, transports untouched ------
            let audio_quiet = audio.poll().map(|n| n == 0).unwrap_or(false)
                && audio.controller().read_attempts() == 0
                && audio.controller().start_count() == 0;
            c.check(
                !audio.is_recording()
                    && audio.controller().state() == LinkState::Idle
                    && audio_quiet,
                "initially OFF: audio poll does not touch the controller",
            );
            let video_quiet = video.poll().map(|o| o.is_none()).unwrap_or(false)
                && video.controller().transport().control_calls() == 0
                && video.controller().transport().payload_calls() == 0;
            c.check(
                !video.is_previewing()
                    && video.controller().state() == LinkState::Idle
                    && video_quiet,
                "initially OFF: camera poll does not touch the transport",
            );
            c.check(
                PcmFormat {
                    channels: 3,
                    ..PcmFormat::CD
                }
                .validate()
                .is_err(),
                "invalid PCM format is rejected before any controller call",
            );
            c.note("initial: microphone=off camera=off indicators=OFF");

            // --- Explicit microphone enable --------------------------------
            let data_cap = wav.len().saturating_sub(WAV_HEADER_LEN);
            let block_bytes = 480 * PcmFormat::CD.frame_bytes();
            let max_blocks = data_cap / block_bytes;
            // One 10 ms block holds 480 frames at 48 kHz.
            let requested = (args.pcm_ms as usize + 9) / 10;
            let blocks = requested.max(1).min(max_blocks);
            c.check(blocks >= 1, "WAV buffer holds at least one 10 ms PCM block");
            let started = blocks >= 1 && audio.start(PcmFormat::CD, wav).is_ok();
            c.check(
                started
                    && audio.is_recording()
                    && audio.controller().state() == LinkState::Streaming
                    && audio.controller().start_count() == 1,
                "explicit microphone enable starts recording (indicator ON)",
            );
            if started {
                let expected_bytes = blocks * block_bytes;
                let drained = audio.drain(blocks).unwrap_or(0);
                c.check(
                    drained == expected_bytes
                        && audio.blocks() == blocks as u64
                        && audio.accepted_bytes() == expected_bytes as u64,
                    "synthetic PCM pulled through the audio controller into the WAV",
                );
                c.note_fmt(format_args!(
                    "audio: ON explicit source=virtual format=48000Hz 2ch 16bit blocks={} bytes={}",
                    audio.blocks(),
                    audio.accepted_bytes()
                ));
                let stop_result = audio.stop();
                let summary = stop_result.ok().flatten();
                c.check(
                    summary.is_some()
                        && !audio.is_recording()
                        && audio.controller().state() == LinkState::Idle
                        && audio.controller().stop_count() == 1,
                    "explicit microphone disable releases controller (indicator OFF)",
                );
                if let Some(summary) = summary {
                    c.check(
                        summary.total_bytes == WAV_HEADER_LEN + expected_bytes
                            && summary.frames == (blocks * 480) as u64
                            && summary.overflow_bytes == 0
                            && summary.crc32 != 0
                            && summary.format == PcmFormat::CD,
                        "finalized WAV header, sizes, CRC-32 and zero overflow are consistent",
                    );
                    c.check(
                        audio.controller().blocks_delivered() == blocks as u64,
                        "no PCM block was read after release",
                    );
                    c.report.pcm_blocks = blocks as u64;
                    c.report.wav_bytes = summary.total_bytes;
                    c.report.wav_frames = summary.frames;
                    c.report.wav_crc32 = summary.crc32;
                    c.note_fmt(format_args!(
                        "audio: OFF released wav={} B frames={} crc32={:#010x}",
                        summary.total_bytes, summary.frames, summary.crc32
                    ));
                }
            }
            let reads_after_stop = audio.controller().read_attempts();
            c.check(
                audio.stop().is_ok()
                    && audio.controller().stop_count() == 1
                    && audio.stop().is_ok()
                    && audio.controller().stop_count() == 1,
                "repeated microphone stop is idempotent",
            );
            c.check(
                audio.poll().map(|n| n == 0).unwrap_or(false)
                    && audio.controller().read_attempts() == reads_after_stop,
                "audio poll after stop never reads the controller again",
            );
            // --- Explicit camera preview enable ----------------------------
            let config = VideoConfig {
                width: 64,
                height: 48,
                prefer_mjpeg: true,
                target_fps: 15,
            };
            match video.start(config) {
                Ok(selected) => {
                    c.check(
                        selected.kind == UvcFormatKind::Mjpeg
                            && selected.format_index == 1
                            && selected.frame_index == 1
                            && selected.width == 64
                            && selected.height == 48
                            && selected.interval_100ns == 666_666
                            && selected.endpoint.address == 0x81,
                        "UVC Probe/Commit negotiated MJPEG 64x48@15fps on endpoint 0x81",
                    );
                    let cam = video.controller().stats();
                    c.check(
                        video.is_previewing()
                            && cam.start_count == 1
                            && cam.control_transfers == 3
                            && cam.set_interface_calls == 1
                            && video.controller().transport().is_streaming()
                            && video.controller().transport().alt() == 1
                            && video.controller().transport().committed(),
                        "explicit camera enable selected the streaming alternate setting",
                    );
                    c.note_fmt(format_args!(
                        "video: ON explicit source=virtual format=MJPEG 64x48@15fps endpoint={:#04x}",
                        selected.endpoint.address
                    ));
                    let wanted = args.frames.max(1) as u32;
                    let mut delivered = 0u32;
                    let mut frames_ok = true;
                    let mut last_bytes = 0usize;
                    let mut last_crc = 0u32;
                    for index in 0..wanted {
                        let mut got = None;
                        for _ in 0..64 {
                            match video.poll() {
                                Ok(Some(info)) => {
                                    got = Some(info);
                                    break;
                                }
                                Ok(None) => {}
                                Err(_) => break,
                            }
                        }
                        match got {
                            Some(info) => {
                                let bytes = video.frame();
                                let expected = if index % 2 == 0 { FRAME_A } else { FRAME_B };
                                let jpeg = inspect_jpeg(bytes);
                                let ok = info.sequence == index + 1
                                    && info.width == 64
                                    && info.height == 48
                                    && info.kind == UvcFormatKind::Mjpeg
                                    && info.bytes == bytes.len()
                                    && bytes == expected
                                    && jpeg
                                        .map(|j| j.width == 64 && j.height == 48 && !j.progressive)
                                        .unwrap_or(false)
                                    && info.fid == (index % 2 == 1);
                                frames_ok &= ok;
                                delivered += 1;
                                last_bytes = info.bytes;
                                last_crc = crate::pcm::crc32(bytes);
                                c.note_fmt(format_args!(
                                    "video: frame {} MJPEG 64x48 bytes={} pts={} fid={} crc32={:#010x}",
                                    info.sequence,
                                    info.bytes,
                                    info.pts.unwrap_or(0),
                                    info.fid as u8,
                                    last_crc
                                ));
                            }
                            None => {
                                frames_ok = false;
                            }
                        }
                    }
                    let stats = video.controller().stats();
                    c.check(
                        frames_ok
                            && delivered == wanted
                            && stats.bad_frames == 0
                            && stats.payload_errors == 0
                            && stats.assembler.frames_completed == wanted as u64
                            && stats.assembler.frames_dropped == 0
                            && video.frames_seen() == wanted as u64,
                        "all requested frames assembled, JPEG-validated, no drops",
                    );
                    c.report.video_frames = delivered;
                    c.report.video_bytes = last_bytes;
                    c.report.video_crc32 = last_crc;
                    c.report.frame_width = 64;
                    c.report.frame_height = 48;
                    c.report.payloads = stats.assembler.payloads;
                    c.report.payload_errors = stats.payload_errors;
                    // Explicit stop.
                    let stop_result = video.stop();
                    c.check(
                        stop_result.is_ok()
                            && !video.is_previewing()
                            && video.controller().state() == LinkState::Idle
                            && !video.controller().transport().is_streaming()
                            && video.controller().transport().alt() == 0
                            && video.frame().is_empty()
                            && video.frame_info().is_none(),
                        "explicit camera preview disable releases interface (indicator OFF)",
                    );
                    c.check(
                        video.controller().stats().stop_count == 1,
                        "exactly one camera release transition occurred",
                    );
                    let payload_calls = video.controller().transport().payload_calls();
                    c.check(
                        video.poll().map(|o| o.is_none()).unwrap_or(false)
                            && video.controller().transport().payload_calls() == payload_calls,
                        "camera poll after stop never reads the transport again",
                    );
                    c.check(
                        video.stop().is_ok() && video.controller().stats().stop_count == 1,
                        "repeated camera preview stop is idempotent",
                    );
                    c.note_fmt(format_args!(
                        "video: OFF released frames={} dropped=0 bad=0",
                        delivered
                    ));
                }
                Err(_) => {
                    c.check(false, "UVC preview negotiation succeeded");
                }
            }
            c.report.audio_starts = audio.controller().start_count();
            c.report.audio_stops = audio.controller().stop_count();
            c.report.video_starts = video.controller().stats().start_count;
            c.report.video_stops = video.controller().stats().stop_count;
        }
    }
    report.passed = report.failures == 0;
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::crc32;

    #[test]
    fn virtual_selftest_passes_and_is_deterministic() {
        let args = CaptureArgs::DEFAULT;
        let mut wav_a = vec![0u8; 64 * 1024];
        let mut frame_a = vec![0u8; 8192];
        let mut lines_a: Vec<String> = Vec::new();
        let report_a = run_virtual(
            &args,
            SelftestBuffers {
                wav: &mut wav_a,
                frame: &mut frame_a,
            },
            &mut |line| lines_a.push(line.to_string()),
        );
        assert!(report_a.passed, "selftest failed: {lines_a:#?}");
        assert_eq!(report_a.failures, 0);
        assert_eq!(report_a.pcm_blocks, 10);
        assert_eq!(report_a.wav_bytes, WAV_HEADER_LEN + 10 * 1920);
        assert_eq!(report_a.wav_frames, 4800);
        assert_eq!(report_a.video_frames, 3);
        assert_eq!(report_a.video_bytes, FRAME_A.len()); // frames A, B, A
        assert_eq!((report_a.frame_width, report_a.frame_height), (64, 48));
        assert_eq!(report_a.audio_starts, 1);
        assert_eq!(report_a.audio_stops, 1);
        assert_eq!(report_a.video_starts, 1);
        assert_eq!(report_a.video_stops, 1);
        assert_eq!(report_a.payload_errors, 0);

        // The WAV buffer contains a canonical RIFF/WAVE file with the reported
        // size and CRC.
        assert_eq!(&wav_a[0..4], b"RIFF");
        assert_eq!(&wav_a[8..12], b"WAVE");
        let data_len = u32::from_le_bytes(wav_a[40..44].try_into().unwrap());
        assert_eq!(data_len as usize, report_a.wav_bytes - WAV_HEADER_LEN);
        assert_eq!(crc32(&wav_a[..report_a.wav_bytes]), report_a.wav_crc32);
        // Deterministic: same args, same CRC and same log.
        let mut wav_b = vec![0u8; 64 * 1024];
        let mut frame_b = vec![0u8; 8192];
        let mut lines_b: Vec<String> = Vec::new();
        let report_b = run_virtual(
            &args,
            SelftestBuffers {
                wav: &mut wav_b,
                frame: &mut frame_b,
            },
            &mut |line| lines_b.push(line.to_string()),
        );
        assert_eq!(report_a, report_b);
        assert_eq!(wav_a, wav_b);
        assert_eq!(frame_a, frame_b);
        assert_eq!(lines_a, lines_b);
        assert!(lines_b.iter().any(|l| l.contains("check ok:")));
        assert!(!lines_b.iter().any(|l| l.contains("FAIL")));
    }

    #[test]
    fn selftest_honours_frame_and_duration_arguments() {
        let args = CaptureArgs::parse("audio=virtual,video=virtual,selftest=1,pcm_ms=50,frames=5")
            .unwrap();
        let mut wav = vec![0u8; 32 * 1024];
        let mut frame = vec![0u8; 8192];
        let mut lines: Vec<String> = Vec::new();
        let report = run_virtual(
            &args,
            SelftestBuffers {
                wav: &mut wav,
                frame: &mut frame,
            },
            &mut |line| lines.push(line.to_string()),
        );
        assert!(report.passed, "{lines:#?}");
        assert_eq!(report.pcm_blocks, 5);
        assert_eq!(report.video_frames, 5);
    }

    #[test]
    fn tiny_buffers_fail_checks_instead_of_panicking() {
        let args = CaptureArgs::DEFAULT;
        let mut wav = vec![0u8; 16]; // cannot hold a WAV header
        let mut frame = vec![0u8; 32]; // cannot hold a frame
        let mut lines: Vec<String> = Vec::new();
        let report = run_virtual(
            &args,
            SelftestBuffers {
                wav: &mut wav,
                frame: &mut frame,
            },
            &mut |line| lines.push(line.to_string()),
        );
        assert!(!report.passed);
        assert!(report.failures > 0);
        assert!(lines.iter().any(|l| l.contains("check FAIL:")));
    }
}
