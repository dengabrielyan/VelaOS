// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! # RustOS capture core (`rustos-capture`)
//!
//! Microphone and camera capture for RustOS, `no_std`, no external crates and
//! no allocation. The crate owns the privacy policy (everything starts off and
//! only an explicit enable starts a stream), native PCM/WAV recording on top
//! of the agreed [`AudioCaptureController`] seam, the USB Video Class (UVC
//! 1.1) class driver on top of the [`UvcTransport`] seam, and status snapshots
//! for system properties.
//!
//! ## Layers
//!
//! * [`state`] - link states, source kinds, verification levels (`transport
//!   verified` / `parser tested` / `hardware untested`), PCM format, errors.
//! * [`pcm`] - `WavRecorder`, `PcmRing`, deterministic `SyntheticPcmSource`,
//!   `VirtualPcmController`, the `AudioCaptureController` trait and
//!   `AudioCaptureSession`.
//! * [`jpeg`] - SOI/EOI/SOF inspection for captured frames.
//! * [`uvc`] - UVC descriptor parsing, format/frame selection, Probe/Commit
//!   payloads and setup packets.
//! * [`payload`] - UVC payload headers and `FrameAssembler`.
//! * [`video`] - `VideoCaptureController` trait and `VideoPreviewSession`.
//! * [`uvc_camera`] - `UvcCamera` class driver and `VirtualUvcTransport`.
//! * [`args`] - strict parser for the fw_cfg configuration string.
//! * [`fwcfg`] - QEMU fw_cfg file-directory decoding.
//! * [`status`] - `CaptureStatus` snapshot and `StatusLines` text renderer.
//! * [`selftest`] - deterministic virtual end-to-end selftest.
//!
//! ## Privacy contract
//!
//! * `AudioCaptureSession::new` / `VideoPreviewSession::new` start nothing;
//!   `poll` before `start` returns idle and never calls the controller or
//!   transport.
//! * `start` is the explicit user/test enable; `stop` always releases the
//!   controller/transport and clears the indicator. Errors also release.
//! * Real HDA capture and real UVC hardware remain `HardwareUntested` until
//!   the audio/USB adapters and physical tests exist; the virtual PCM link and
//!   the UVC parser + recorded-frame virtual camera are verified separately.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod args;
pub mod fwcfg;
pub mod jpeg;
pub mod payload;
pub mod pcm;
pub mod selftest;
pub mod sine_table;
pub mod state;
pub mod status;
pub mod uvc;
pub mod uvc_camera;
pub mod video;

pub use args::{ArgsError, AudioMode, CaptureArgs, MAX_ARGS_LEN, VideoMode};
pub use jpeg::{JpegInfo, inspect_jpeg, validate_frame};
pub use payload::{AssemblerStats, FrameAssembler, FrameMeta, PayloadHeader, parse_payload_header};
pub use pcm::{
    AudioCaptureController, AudioCaptureInfo, AudioCaptureSession, MAX_PCM_BLOCK, PcmRing,
    SYNTH_AMPLITUDE, SYNTH_FREQ_HZ, SyntheticPcmSource, VirtualPcmController, WAV_HEADER_LEN,
    WavRecorder, WavSummary, crc32, write_wav_header,
};
pub use selftest::{SelftestBuffers, SelftestReport, run_virtual};
pub use state::{
    CaptureError, LinkState, PcmFormat, SourceKind, Verification,
};
pub use status::{
    AudioStatus, CaptureStatus, STATUS_LINE_LEN, STATUS_MAX_LINES, StatusLines, VideoStatus,
    status_lines, write_status,
};
pub use uvc::{
    EndpointTransfer, FormatDescriptor, FrameDescriptor, PROBE_LEN, ProbeParams, SelectedFormat,
    SetupPacket, StreamEndpoint, UvcFormatKind, UvcTopology, VideoConfig, parse_descriptors,
};
pub use uvc_camera::{
    UvcCamera, UvcCameraStats, UvcTransport, VirtualUvcTransport,
};
pub use video::{
    FrameInfo, VideoCaptureController, VideoCaptureInfo, VideoPreviewSession,
};
