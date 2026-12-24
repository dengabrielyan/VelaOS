// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Danya Gabrielyan

//! RustOS audio: real Intel HDA playback and the shared audio property model.
//!
//! The crate is `#![no_std]`, has no dependencies and performs no memory
//! allocation. Hardware access is abstracted by [`hda::HdaIo`], so the full
//! CORB/RIRB command path, output routing, BDL programming, PCM scaling and
//! playback state can be tested on the host or against QEMU's
//! `ich9-intel-hda` + `hda-output` model.
//!
//! Playback is fixed to 48 kHz, signed 16-bit PCM, stereo interleaved. A
//! single inline buffer holds up to [`PCM_MAX_BYTES`] bytes. Capture is never
//! armed: [`hda::HdaController::capture_points`] only publishes advertised
//! ADC attachment points for the capture subsystem.

#![no_std]
#![forbid(unsafe_code)]

pub mod hda;
pub mod state;
pub mod wav;

pub use hda::{
    BdlEntry, CapturePoint, ControllerInfo, DmaLayout, HdaController, HdaError, HdaIo, OutputPath,
    PlaybackStatus, BDL_ENTRIES, CORB_ENTRIES, PCM_CHANNELS, PCM_MAX_BYTES, PCM_MAX_SAMPLES,
    PCM_SAMPLE_RATE, RIRB_ENTRIES,
};
pub use state::{AudioState, DEFAULT_VOLUME};
pub use wav::{
    decode_wav, decode_wav_into, generate_notification, generate_notification_into, generate_tone,
    generate_tone_into, WavError, WavInfo,
};
