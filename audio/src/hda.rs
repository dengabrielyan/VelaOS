//! Intel High Definition Audio controller/codec playback driver.
//!
//! The driver polls CORB/RIRB commands, discovers audio output converters
//! and output pins, programs a BDL-backed PCM stream and never arms an input
//! stream. All MMIO and DMA access goes through [`HdaIo`], keeping this code
//! safe and host-testable; the kernel adapter supplies volatile identity-mapped
//! access and static DMA memory.

use crate::state::AudioState;
use crate::wav::{self, WavError};

/// 48 kHz PCM sample rate used by notifications and WAV playback.
pub const PCM_SAMPLE_RATE: u32 = 48_000;
/// Fixed stereo output.
pub const PCM_CHANNELS: usize = 2;
/// Maximum interleaved `i16` samples kept in the inline playback source.
pub const PCM_MAX_SAMPLES: usize = 65_536;
/// Maximum PCM bytes (`128 KiB`, about 0.68 s of 48 kHz stereo S16).
pub const PCM_MAX_BYTES: usize = PCM_MAX_SAMPLES * 2;
/// CORB command ring entries (also fixed by the programmed controller size).
pub const CORB_ENTRIES: usize = 256;
/// RIRB response ring entries.
pub const RIRB_ENTRIES: usize = 256;
/// BDL entries covering 4 KiB fragments of the bounded PCM buffer.
pub const BDL_ENTRIES: usize = PCM_MAX_BYTES / BDL_FRAGMENT_BYTES;
/// Size of one BDL fragment.
pub const BDL_FRAGMENT_BYTES: usize = 4096;
/// Intel HDA BAR0 window size.
pub const HDA_MMIO_SIZE: u64 = 0x4000;

/// One 16-byte HDA Buffer Descriptor List entry.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BdlEntry {
    pub address: u64,
    pub length: u32,
    pub flags: u32,
}

const _: () = assert!(core::mem::size_of::<BdlEntry>() == 16);

/// DMA addresses of the caller-owned static HDA rings and PCM buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaLayout {
    pub corb_base: u64,
    pub rirb_base: u64,
    pub bdl_base: u64,
    pub pcm_base: u64,
    /// Inline source-sample region (same size as [`PCM_MAX_BYTES`]).
    pub source_base: u64,
}

impl DmaLayout {
    /// Validate alignment and non-overlap of all four DMA regions.
    pub const fn validate(&self) -> Result<(), HdaError> {
        let regions = [
            (self.corb_base, CORB_ENTRIES * 4),
            (self.rirb_base, RIRB_ENTRIES * 8),
            (self.bdl_base, BDL_ENTRIES * 16),
            (self.pcm_base, PCM_MAX_BYTES),
            (self.source_base, PCM_MAX_BYTES),
        ];
        let mut i = 0;
        while i < regions.len() {
            let (start, len) = regions[i];
            if start == 0 || start & 0x7F != 0 {
                return Err(HdaError::InvalidDmaLayout);
            }
            let Some(end) = start.checked_add(len as u64) else {
                return Err(HdaError::InvalidDmaLayout);
            };
            let mut j = i + 1;
            while j < regions.len() {
                let (other_start, other_len) = regions[j];
                let Some(other_end) = other_start.checked_add(other_len as u64) else {
                    return Err(HdaError::InvalidDmaLayout);
                };
                if start < other_end && other_start < end {
                    return Err(HdaError::InvalidDmaLayout);
                }
                j += 1;
            }
            i += 1;
        }
        Ok(())
    }
}

/// Register and DMA access required by [`HdaController`].
pub trait HdaIo {
    fn read8(&mut self, offset: u16) -> u8;
    fn write8(&mut self, offset: u16, value: u8);
    fn read16(&mut self, offset: u16) -> u16;
    fn write16(&mut self, offset: u16, value: u16);
    fn read32(&mut self, offset: u16) -> u32;
    fn write32(&mut self, offset: u16, value: u32);
    /// Read a 32-bit word from identity-addressed DMA memory.
    fn dma_read32(&mut self, address: u64) -> u32;
    /// Write a 32-bit word to identity-addressed DMA memory.
    fn dma_write32(&mut self, address: u64, value: u32);
    /// Read a little-endian 16-bit word from DMA memory.
    fn dma_read16(&mut self, address: u64) -> u16 {
        let aligned = address & !3;
        let word = self.dma_read32(aligned);
        (word >> (((address & 2) as u32) * 8)) as u16
    }
    /// Write a little-endian 16-bit word to DMA memory.
    fn dma_write16(&mut self, address: u64, value: u16) {
        let aligned = address & !3;
        let shift = ((address & 2) as u32) * 8;
        let mut word = self.dma_read32(aligned);
        word = (word & !(0xffffu32 << shift)) | ((value as u32) << shift);
        self.dma_write32(aligned, word);
    }
    /// Busy-wait delay used only while polling controller/codec handshakes.
    fn delay_us(&mut self, microseconds: u32);
}

/// HDA driver error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdaError {
    InvalidDmaLayout,
    ControllerResetTimeout,
    RingResetTimeout,
    CommandTimeout,
    NoCodec,
    NoOutput,
    InvalidOutput,
    InvalidStream,
    UnsupportedCodecFormat,
    NoPcmData,
    Wav(WavError),
}

impl From<WavError> for HdaError {
    fn from(error: WavError) -> Self {
        Self::Wav(error)
    }
}

/// Summary of the probed controller/codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControllerInfo {
    pub gcap: u16,
    pub version_minor: u8,
    pub version_major: u8,
    pub codec_addr: u8,
    pub vendor_id: u32,
    pub nodes: usize,
    pub input_streams: u8,
    pub output_streams: u8,
    pub outputs: usize,
    pub selected_output: usize,
}

/// Discovered playback path from an output pin to an audio output converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputPath {
    pub pin_nid: u8,
    pub dac_nid: u8,
    pub config_default: u32,
    /// Default-device nibble from the pin configuration (0 line, 1 speaker,
    /// 2 headphone, ...).
    pub device: u8,
    nodes: [u8; MAX_PATH_NODES],
    node_count: u8,
    edge_connection: [u8; MAX_PATH_NODES],
}

impl OutputPath {
    const EMPTY: Self = Self {
        pin_nid: 0,
        dac_nid: 0,
        config_default: 0,
        device: 0,
        nodes: [0; MAX_PATH_NODES],
        node_count: 0,
        edge_connection: [0; MAX_PATH_NODES],
    };

    /// Short human-readable name derived from the pin default configuration.
    pub const fn label(&self) -> &'static str {
        match self.device {
            0 => "Line Out",
            1 => "Speaker",
            2 => "Headphones",
            3 => "CD",
            4 => "SPDIF Out",
            5 => "Digital Out",
            6 => "Modem Line",
            7 => "Modem Handset",
            8 => "Line In",
            9 => "Aux",
            10 => "Mic In",
            11 => "Telephony",
            12 => "SPDIF In",
            13 => "Digital In",
            _ => "Audio Output",
        }
    }
}

/// Read-only capture attachment point advertised for the capture subsystem.
///
/// `enabled` is always `false`; the playback driver never assigns an input
/// stream or enables an input pin/converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapturePoint {
    pub codec_addr: u8,
    pub adc_nid: u8,
    pub enabled: bool,
}

/// State returned by [`HdaController::poll`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackStatus {
    Idle,
    Playing {
        position_bytes: u32,
        total_bytes: u32,
    },
    Completed,
}

const MAX_WIDGETS: usize = 64;
const MAX_OUTPUTS: usize = 8;
const MAX_CAPTURE_POINTS: usize = 4;
const MAX_CONNECTIONS: usize = 32;
const MAX_PATH_NODES: usize = 8;

const WIDGET_AUDIO_OUT: u8 = 0;
const WIDGET_AUDIO_IN: u8 = 1;
const WIDGET_SELECTOR: u8 = 3;
const WIDGET_PIN: u8 = 4;

const REG_GCAP: u16 = 0x00;
const REG_VMIN: u16 = 0x02;
const REG_VMAJ: u16 = 0x03;
const REG_GCTL: u16 = 0x08;
const REG_STATESTS: u16 = 0x0e;
const REG_INTCTL: u16 = 0x20;
const REG_CORBLBASE: u16 = 0x40;
const REG_CORBUBASE: u16 = 0x44;
const REG_CORBWP: u16 = 0x48;
const REG_CORBRP: u16 = 0x4a;
const REG_CORBCTL: u16 = 0x4c;
const REG_CORBSTS: u16 = 0x4d;
const REG_CORBSIZE: u16 = 0x4e;
const REG_RIRBLBASE: u16 = 0x50;
const REG_RIRBUBASE: u16 = 0x54;
const REG_RIRBWP: u16 = 0x58;
const REG_RINTCNT: u16 = 0x5a;
const REG_RIRBCTL: u16 = 0x5c;
const REG_RIRBSTS: u16 = 0x5d;
const REG_RIRBSIZE: u16 = 0x5e;

const GCTL_RESET: u32 = 1 << 0;
const CORBRP_RESET: u16 = 1 << 15;
const RIRBWP_RESET: u16 = 1 << 15;
const RING_DMA_ENABLE: u8 = 1 << 1;
const RING_IRQ_ENABLE: u8 = 1 << 0;
const RIRB_STATUS_IRQ: u8 = 1 << 0;
const RING_SIZE_256: u8 = 2;

const STREAM_BASE: u16 = 0x80;
const STREAM_STRIDE: u16 = 0x20;
const SD_CTL: u16 = 0x00;
const SD_STS: u16 = 0x03;
const SD_LPIB: u16 = 0x04;
const SD_CBL: u16 = 0x08;
const SD_LVI: u16 = 0x0c;
const SD_FORMAT: u16 = 0x12;
const SD_BDPL: u16 = 0x18;
const SD_BDPU: u16 = 0x1c;
const SD_CTL_STREAM_RESET: u32 = 1 << 0;
const SD_CTL_RUN: u32 = 1 << 1;
const SD_CTL_IOCE: u32 = 1 << 2;
const SD_CTL_STREAM_TAG_SHIFT: u32 = 20;
const SD_INT_COMPLETE: u8 = 1 << 2;
const SD_INT_MASK: u8 = 0x1c;

const PARAM_NODE_COUNT: u32 = 0x04;
const PARAM_FUNCTION_TYPE: u32 = 0x05;
const PARAM_WIDGET_CAP: u32 = 0x09;
const PARAM_PIN_CAP: u32 = 0x0c;
const PARAM_CONNLIST_LEN: u32 = 0x0e;
const WIDGET_CAP_TYPE_SHIFT: u32 = 20;
const PIN_CAP_OUT: u32 = 1 << 4;
const FUNCTION_TYPE_AUDIO: u32 = 0x01;

const VERB_PARAMETERS: u16 = 0x0f00;
const VERB_GET_CONNECT_LIST: u16 = 0x0f02;
const VERB_GET_CONFIG_DEFAULT: u16 = 0x0f1c;
const VERB_SET_STREAM_FORMAT: u16 = 0x0200;
const VERB_SET_CHANNEL_STREAMID: u16 = 0x0706;
const VERB_SET_POWER_STATE: u16 = 0x0705;
const VERB_SET_CONNECT_SEL: u16 = 0x0701;
const VERB_SET_PIN_WIDGET_CONTROL: u16 = 0x0707;
const PIN_CTL_OUT_ENABLE: u32 = 1 << 6;
const PIN_CTL_HP_ENABLE: u32 = 1 << 7;
const STREAM_FORMAT_48K_STEREO_16: u32 = 0x11;

const COMMAND_TIMEOUT_US: u32 = 20_000;
const RESET_TIMEOUT_US: u32 = 20_000;
const WAIT_STEP_US: u32 = 50;
const STREAM_TAG: u8 = 1;

#[derive(Clone, Copy)]
struct Widget {
    nid: u8,
    kind: u8,
}

impl Widget {
    const EMPTY: Self = Self { nid: 0, kind: 0xff };
}

/// Polled Intel HDA playback controller.
pub struct HdaController<I: HdaIo> {
    io: I,
    dma: DmaLayout,
    gcap: u16,
    version_minor: u8,
    version_major: u8,
    input_streams: u8,
    output_streams: u8,
    codec_addr: u8,
    vendor_id: u32,
    corb_wp: u8,
    rirb_wp: u8,
    widgets: [Widget; MAX_WIDGETS],
    widget_count: usize,
    outputs: [OutputPath; MAX_OUTPUTS],
    output_count: usize,
    capture_points: [CapturePoint; MAX_CAPTURE_POINTS],
    capture_count: usize,
    state: AudioState,
    source_len: usize,
    playing: bool,
    stream_base: u16,
    total_bytes: u32,
}

impl<I: HdaIo> HdaController<I> {
    /// Construct the driver around MMIO/DMA access and static DMA addresses.
    pub fn new(io: I, dma: DmaLayout) -> Result<Self, HdaError> {
        dma.validate()?;
        Ok(Self {
            io,
            dma,
            gcap: 0,
            version_minor: 0,
            version_major: 0,
            input_streams: 0,
            output_streams: 0,
            codec_addr: 0,
            vendor_id: 0,
            corb_wp: 0,
            rirb_wp: 0,
            widgets: [Widget::EMPTY; MAX_WIDGETS],
            widget_count: 0,
            outputs: [OutputPath::EMPTY; MAX_OUTPUTS],
            output_count: 0,
            capture_points: [CapturePoint {
                codec_addr: 0,
                adc_nid: 0,
                enabled: false,
            }; MAX_CAPTURE_POINTS],
            capture_count: 0,
            state: AudioState::new(),
            source_len: 0,
            playing: false,
            stream_base: 0,
            total_bytes: 0,
        })
    }

    /// Borrow the hardware backend (used by the kernel adapter for
    /// diagnostics and by the deterministic HDA test backend).
    pub fn io_mut(&mut self) -> &mut I {
        &mut self.io
    }

    /// Reset the controller, enumerate the first codec and discover outputs.
    pub fn init(&mut self) -> Result<ControllerInfo, HdaError> {
        self.io.write32(REG_INTCTL, 0);
        self.gcap = self.io.read16(REG_GCAP);
        self.version_minor = self.io.read8(REG_VMIN);
        self.version_major = self.io.read8(REG_VMAJ);

        let raw_inputs = ((self.gcap >> 8) & 0x0f) as u8;
        let raw_outputs = ((self.gcap >> 12) & 0x0f) as u8;
        // HDA encodes stream counts directly; zero means no stream of that
        // direction. QEMU's ICH9 reports four inputs and four outputs.
        self.input_streams = raw_inputs;
        self.output_streams = raw_outputs;
        if self.output_streams == 0 {
            return Err(HdaError::InvalidStream);
        }

        self.reset_controller()?;
        self.setup_rings()?;

        let statests = self.io.read16(REG_STATESTS);
        self.io.write16(REG_STATESTS, statests);
        let Some(codec_addr) = (0u8..15).find(|bit| statests & (1 << bit) != 0) else {
            return Err(HdaError::NoCodec);
        };
        self.codec_addr = codec_addr;

        self.vendor_id = self.command(0, VERB_PARAMETERS, 0)?;
        self.enumerate(codec_addr)?;
        if self.output_count == 0 {
            return Err(HdaError::NoOutput);
        }

        // Use the first output stream descriptor (after all input descriptors).
        self.stream_base = STREAM_BASE + (self.input_streams as u16) * STREAM_STRIDE;
        let _ = self.state.select_output(0, self.output_count);
        self.configure_path(0, false)?;
        Ok(self.info())
    }

    /// Probed controller/codec summary.
    pub fn info(&self) -> ControllerInfo {
        ControllerInfo {
            gcap: self.gcap,
            version_minor: self.version_minor,
            version_major: self.version_major,
            codec_addr: self.codec_addr,
            vendor_id: self.vendor_id,
            nodes: self.widget_count,
            input_streams: self.input_streams,
            output_streams: self.output_streams,
            outputs: self.output_count,
            selected_output: self.state.output(),
        }
    }

    /// Discovered output paths in discovery order.
    pub fn outputs(&self) -> &[OutputPath] {
        &self.outputs[..self.output_count]
    }

    /// Capture ADC attachment points. They are always disabled and no input
    /// stream is programmed by this driver.
    pub fn capture_points(&self) -> &[CapturePoint] {
        &self.capture_points[..self.capture_count]
    }

    /// Current audio property state.
    pub const fn state(&self) -> AudioState {
        self.state
    }

    /// Sets master volume in percent; applies on the next playback start.
    pub fn set_volume(&mut self, percent: u8) -> u8 {
        self.state.set_volume(percent)
    }

    /// Mutes immediately (stopping active output) or unmutes future playback.
    pub fn set_muted(&mut self, muted: bool) -> bool {
        let result = self.state.set_muted(muted);
        if result && self.playing {
            self.stop();
        }
        result
    }

    /// Selects an output path and routes the stopped stream to it.
    pub fn select_output(&mut self, index: usize) -> Result<(), HdaError> {
        if index >= self.output_count {
            return Err(HdaError::InvalidOutput);
        }
        if self.playing {
            self.stop();
        }
        if index == self.state.output() {
            return Ok(());
        }
        let old = self.outputs[self.state.output()].dac_nid;
        let _ = self.command(old, VERB_SET_CHANNEL_STREAMID, 0);
        let _ = self.state.select_output(index, self.output_count);
        self.configure_path(index, false)
    }

    /// Decode and start a bounded 48 kHz 16-bit mono/stereo PCM WAV.
    pub fn play_wav(&mut self, bytes: &[u8]) -> Result<wav::WavInfo, HdaError> {
        let info = wav::decode_wav_into(bytes, PCM_MAX_SAMPLES, |index, sample| {
            self.write_source_sample(index, sample);
        })?;
        self.source_len = info.output_samples;
        self.start_loaded()?;
        Ok(info)
    }

    /// Start a generated bounded tone.
    pub fn play_tone(&mut self, frequency_hz: u32, duration_ms: u16) -> Result<usize, HdaError> {
        self.source_len = 0;
        let samples =
            wav::generate_tone_into(PCM_MAX_SAMPLES, frequency_hz, duration_ms, |sample| {
                let index = self.source_len;
                self.write_source_sample(index, sample);
                self.source_len += 1;
            })?;
        self.start_loaded()?;
        Ok(samples)
    }

    /// Start the two-tone system notification chime.
    pub fn play_notification(&mut self) -> Result<usize, HdaError> {
        self.source_len = 0;
        let samples = wav::generate_notification_into(PCM_MAX_SAMPLES, |sample| {
            let index = self.source_len;
            self.write_source_sample(index, sample);
            self.source_len += 1;
        })?;
        self.start_loaded()?;
        Ok(samples)
    }

    /// Stop active playback and clear stream status.
    pub fn stop(&mut self) {
        if self.stream_base != 0 {
            let base = self.stream_base;
            let ctl = self.io.read32(base + SD_CTL) & !(SD_CTL_RUN | SD_CTL_IOCE);
            self.io.write32(base + SD_CTL, ctl);
            self.reset_stream(base);
            let status = self.io.read8(base + SD_STS);
            self.io.write8(base + SD_STS, status & SD_INT_MASK);
        }
        if self.output_count != 0 {
            let dac = self.outputs[self.state.output()].dac_nid;
            let _ = self.command(dac, VERB_SET_CHANNEL_STREAMID, 0);
        }
        self.playing = false;
    }

    /// Poll stream progress; safe to call from the cooperative GUI loop.
    pub fn poll(&mut self) -> PlaybackStatus {
        if !self.playing {
            return PlaybackStatus::Idle;
        }
        let base = self.stream_base;
        let ctl = self.io.read32(base + SD_CTL);
        let status = self.io.read8(base + SD_STS);
        if status & SD_INT_COMPLETE != 0 || ctl & SD_CTL_RUN == 0 {
            self.io.write8(base + SD_STS, status & SD_INT_MASK);
            let stop = self.io.read32(base + SD_CTL) & !SD_CTL_RUN;
            self.io.write32(base + SD_CTL, stop);
            let dac = self.outputs[self.state.output()].dac_nid;
            let _ = self.command(dac, VERB_SET_CHANNEL_STREAMID, 0);
            self.playing = false;
            return PlaybackStatus::Completed;
        }
        let position = self.io.read32(base + SD_LPIB);
        PlaybackStatus::Playing {
            position_bytes: position,
            total_bytes: self.total_bytes,
        }
    }

    fn reset_controller(&mut self) -> Result<(), HdaError> {
        let gctl = self.io.read32(REG_GCTL);
        if gctl & GCTL_RESET != 0 {
            self.io.write32(REG_GCTL, gctl & !GCTL_RESET);
            self.wait32(REG_GCTL, |v| v & GCTL_RESET == 0)?;
            self.io.delay_us(1000);
        }
        let gctl = self.io.read32(REG_GCTL);
        self.io.write32(REG_GCTL, (gctl & !GCTL_RESET) | GCTL_RESET);
        self.wait32(REG_GCTL, |v| v & GCTL_RESET != 0)?;
        self.io.delay_us(1000);
        Ok(())
    }

    fn setup_rings(&mut self) -> Result<(), HdaError> {
        self.io.write32(REG_CORBLBASE, self.dma.corb_base as u32);
        self.io
            .write32(REG_CORBUBASE, (self.dma.corb_base >> 32) as u32);
        self.io.write32(REG_RIRBLBASE, self.dma.rirb_base as u32);
        self.io
            .write32(REG_RIRBUBASE, (self.dma.rirb_base >> 32) as u32);

        self.io.write8(REG_CORBCTL, 0);
        self.io.write8(REG_RIRBCTL, 0);
        self.io.write16(REG_CORBWP, 0);

        let rp = self.io.read16(REG_CORBRP);
        if rp & CORBRP_RESET == 0 {
            self.io.write16(REG_CORBRP, rp | CORBRP_RESET);
            self.wait16(REG_CORBRP, |v| v & CORBRP_RESET != 0)?;
            self.io.write16(REG_CORBRP, 0);
            self.wait16(REG_CORBRP, |v| v & CORBRP_RESET == 0)?;
        } else {
            self.io.write16(REG_CORBRP, 0);
            self.wait16(REG_CORBRP, |v| v & CORBRP_RESET == 0)?;
        }

        self.io.write16(REG_RIRBWP, RIRBWP_RESET);
        self.wait16(REG_RIRBWP, |v| v & 0xff == 0)?;

        let corb_size = self.io.read8(REG_CORBSIZE);
        self.io
            .write8(REG_CORBSIZE, (corb_size & !0x03) | RING_SIZE_256);
        let rirb_size = self.io.read8(REG_RIRBSIZE);
        self.io
            .write8(REG_RIRBSIZE, (rirb_size & !0x03) | RING_SIZE_256);
        self.io.write16(REG_RINTCNT, 1);
        let csts = self.io.read8(REG_CORBSTS);
        self.io.write8(REG_CORBSTS, csts);
        let rsts = self.io.read8(REG_RIRBSTS);
        self.io.write8(REG_RIRBSTS, rsts);

        self.io.write8(REG_CORBCTL, RING_DMA_ENABLE);
        // RINTCNT=1 plus the response IRQ status cleared after every polled
        // response re-arms the controller ring without enabling CPU IRQs.
        self.io
            .write8(REG_RIRBCTL, RING_DMA_ENABLE | RING_IRQ_ENABLE);
        self.corb_wp = 0;
        self.rirb_wp = 0;
        Ok(())
    }

    fn wait32<F: Fn(u32) -> bool>(&mut self, offset: u16, predicate: F) -> Result<(), HdaError> {
        let mut waited = 0u32;
        loop {
            if predicate(self.io.read32(offset)) {
                return Ok(());
            }
            if waited >= RESET_TIMEOUT_US {
                return Err(HdaError::ControllerResetTimeout);
            }
            self.io.delay_us(WAIT_STEP_US);
            waited += WAIT_STEP_US;
        }
    }

    fn wait16<F: Fn(u16) -> bool>(&mut self, offset: u16, predicate: F) -> Result<(), HdaError> {
        let mut waited = 0u32;
        loop {
            if predicate(self.io.read16(offset)) {
                return Ok(());
            }
            if waited >= RESET_TIMEOUT_US {
                return Err(HdaError::RingResetTimeout);
            }
            self.io.delay_us(WAIT_STEP_US);
            waited += WAIT_STEP_US;
        }
    }

    fn command(&mut self, nid: u8, verb: u16, payload: u32) -> Result<u32, HdaError> {
        let command = ((self.codec_addr as u32) << 28)
            | ((nid as u32) << 20)
            | ((verb as u32) << 8)
            | (payload & 0xff);
        self.corb_wp = self.corb_wp.wrapping_add(1);
        let index = self.corb_wp as usize;
        self.io
            .dma_write32(self.dma.corb_base + (index as u64) * 4, command);
        self.io.write16(REG_CORBWP, self.corb_wp as u16);

        let mut waited = 0u32;
        loop {
            let wp = (self.io.read16(REG_RIRBWP) & 0xff) as u8;
            if wp != self.rirb_wp {
                self.rirb_wp = wp;
                let response = self.io.dma_read32(self.dma.rirb_base + (wp as u64) * 8);
                // Acknowledge the one-response threshold so QEMU/real HDA
                // keeps running CORB entries while interrupts stay masked.
                self.io.write8(REG_RIRBSTS, RIRB_STATUS_IRQ);
                return Ok(response);
            }
            if waited >= COMMAND_TIMEOUT_US {
                return Err(HdaError::CommandTimeout);
            }
            self.io.delay_us(WAIT_STEP_US);
            waited += WAIT_STEP_US;
        }
    }

    fn widget_kind(&self, nid: u8) -> Option<u8> {
        self.widgets[..self.widget_count]
            .iter()
            .find(|widget| widget.nid == nid)
            .map(|widget| widget.kind)
    }

    fn enumerate(&mut self, codec_addr: u8) -> Result<(), HdaError> {
        self.widget_count = 0;
        self.output_count = 0;
        self.capture_count = 0;

        // Root node children are function groups; each audio function group
        // then advertises the contiguous widget range (DAC/ADC/pins/...).
        let groups_response = self.command(0, VERB_PARAMETERS, PARAM_NODE_COUNT)?;
        let group_count = (groups_response & 0xff) as usize;
        let group_start = ((groups_response >> 16) & 0xff) as u8;
        if group_count == 0 || group_count > 255 {
            return Err(HdaError::UnsupportedCodecFormat);
        }
        for group_offset in 0..group_count {
            let group_nid = group_start.wrapping_add(group_offset as u8);
            let function_type = self.command(group_nid, VERB_PARAMETERS, PARAM_FUNCTION_TYPE)?;
            if function_type & 0xff != FUNCTION_TYPE_AUDIO {
                continue;
            }
            let nodes_response = self.command(group_nid, VERB_PARAMETERS, PARAM_NODE_COUNT)?;
            let node_count = (nodes_response & 0xff) as usize;
            let node_start = ((nodes_response >> 16) & 0xff) as u8;
            for offset in 0..node_count {
                let nid = node_start.wrapping_add(offset as u8);
                if self.widget_count >= MAX_WIDGETS {
                    break;
                }
                let caps = self.command(nid, VERB_PARAMETERS, PARAM_WIDGET_CAP)?;
                let kind = ((caps >> WIDGET_CAP_TYPE_SHIFT) & 0x0f) as u8;
                self.widgets[self.widget_count] = Widget { nid, kind };
                self.widget_count += 1;
                if kind == WIDGET_AUDIO_IN && self.capture_count < MAX_CAPTURE_POINTS {
                    self.capture_points[self.capture_count] = CapturePoint {
                        codec_addr,
                        adc_nid: nid,
                        enabled: false,
                    };
                    self.capture_count += 1;
                }
            }
        }

        for offset in 0..self.widget_count {
            let widget = self.widgets[offset];
            if widget.kind != WIDGET_PIN {
                continue;
            }
            let pin_caps = self.command(widget.nid, VERB_PARAMETERS, PARAM_PIN_CAP)?;
            if pin_caps & PIN_CAP_OUT == 0 {
                continue;
            }
            let config = self.command(widget.nid, VERB_GET_CONFIG_DEFAULT, 0)?;
            if let Some(path) = self.find_path(widget.nid, config) {
                if self.output_count < MAX_OUTPUTS {
                    self.outputs[self.output_count] = path;
                    self.output_count += 1;
                }
            }
        }
        Ok(())
    }

    fn find_path(&mut self, pin_nid: u8, config: u32) -> Option<OutputPath> {
        let mut seen = [false; 256];
        let mut parent = [0u8; 256];
        let mut edge = [0u8; 256];
        let mut queue = [0u8; MAX_WIDGETS];
        let mut head = 0usize;
        let mut tail = 1usize;
        queue[0] = pin_nid;
        seen[pin_nid as usize] = true;
        let mut dac = None;

        'search: while head < tail {
            let current = queue[head];
            head += 1;
            let mut connections = [0u8; MAX_CONNECTIONS];
            let count = self.read_connections(current, &mut connections).ok()?;
            for (index, next) in connections[..count].iter().copied().enumerate() {
                if next == 0 || seen[next as usize] {
                    continue;
                }
                seen[next as usize] = true;
                parent[next as usize] = current;
                edge[next as usize] = index as u8;
                if tail >= MAX_WIDGETS {
                    break;
                }
                queue[tail] = next;
                tail += 1;
                if self.widget_kind(next) == Some(WIDGET_AUDIO_OUT) {
                    dac = Some(next);
                    break 'search;
                }
            }
        }
        let dac_nid = dac?;

        let mut reversed = [0u8; MAX_PATH_NODES];
        let mut count = 0usize;
        let mut node = dac_nid;
        loop {
            if count >= MAX_PATH_NODES {
                return None;
            }
            reversed[count] = node;
            count += 1;
            if node == pin_nid {
                break;
            }
            node = parent[node as usize];
            if node == 0 {
                return None;
            }
        }

        let mut path = OutputPath {
            pin_nid,
            dac_nid,
            config_default: config,
            device: ((config >> 4) & 0x0f) as u8,
            ..OutputPath::EMPTY
        };
        path.node_count = count as u8;
        for index in 0..count {
            path.nodes[index] = reversed[count - 1 - index];
        }
        for index in 0..count.saturating_sub(1) {
            path.edge_connection[index] = edge[path.nodes[index + 1] as usize];
        }
        Some(path)
    }

    fn read_connections(
        &mut self,
        nid: u8,
        out: &mut [u8; MAX_CONNECTIONS],
    ) -> Result<usize, HdaError> {
        let info = self.command(nid, VERB_PARAMETERS, PARAM_CONNLIST_LEN)?;
        let total = (info & 0x7f) as usize;
        if total == 0 {
            return Ok(0);
        }
        let long = info & 0x80 != 0;
        let mut written = 0usize;
        let mut index = 0usize;
        while index < total && written < MAX_CONNECTIONS {
            let response = self.command(nid, VERB_GET_CONNECT_LIST, index as u32)?;
            if long {
                for half in 0..2 {
                    if written >= MAX_CONNECTIONS {
                        break;
                    }
                    let entry = ((response >> (half * 16)) & 0xffff) as u16;
                    if entry != 0xffff {
                        out[written] = entry as u8;
                        written += 1;
                    }
                }
                index += 2;
            } else {
                for slot in 0..4 {
                    if written >= MAX_CONNECTIONS {
                        break;
                    }
                    let entry = ((response >> (slot * 8)) & 0xff) as u8;
                    if entry != 0xff {
                        out[written] = entry;
                        written += 1;
                    }
                }
                index += 4;
            }
        }
        Ok(written)
    }

    fn configure_path(&mut self, index: usize, bind_stream: bool) -> Result<(), HdaError> {
        let path = self.outputs[index];
        let count = path.node_count as usize;
        for node in &path.nodes[..count] {
            self.command(*node, VERB_SET_POWER_STATE, 0)?;
        }
        for edge in 0..count.saturating_sub(1) {
            let parent = path.nodes[edge];
            if self.widget_kind(parent) == Some(WIDGET_SELECTOR) {
                self.command(
                    parent,
                    VERB_SET_CONNECT_SEL,
                    path.edge_connection[edge] as u32,
                )?;
            }
        }
        let pin_control = if path.device == 2 {
            PIN_CTL_HP_ENABLE
        } else {
            PIN_CTL_OUT_ENABLE
        };
        self.command(path.pin_nid, VERB_SET_PIN_WIDGET_CONTROL, pin_control)?;

        self.command(
            path.dac_nid,
            VERB_SET_STREAM_FORMAT,
            STREAM_FORMAT_48K_STEREO_16,
        )?;
        let stream_id = if bind_stream {
            (STREAM_TAG as u32) << 4
        } else {
            0
        };
        self.command(path.dac_nid, VERB_SET_CHANNEL_STREAMID, stream_id)?;
        Ok(())
    }

    fn scaled_sample(&self, sample: i16) -> i16 {
        let gain = self.state.effective_percent() as i32;
        ((sample as i32 * gain) / 100) as i16
    }

    fn write_source_sample(&mut self, index: usize, sample: i16) {
        self.io
            .dma_write16(self.dma.source_base + (index as u64) * 2, sample as u16);
    }

    fn write_scaled_pcm(&mut self) {
        let samples = self.source_len.min(PCM_MAX_SAMPLES) & !1;
        let mut index = 0usize;
        while index < samples {
            let source_word = self
                .io
                .dma_read32(self.dma.source_base + (index as u64) * 2);
            let left_sample = source_word as u16 as i16;
            let right_sample = (source_word >> 16) as u16 as i16;
            let left = self.scaled_sample(left_sample) as u16;
            let right = self.scaled_sample(right_sample) as u16;
            let word = (left as u32) | ((right as u32) << 16);
            self.io
                .dma_write32(self.dma.pcm_base + (index as u64) * 2, word);
            index += 2;
        }
    }

    fn fill_bdl(&mut self) -> usize {
        let total_bytes = self.source_len * 2;
        let fragments = total_bytes.div_ceil(BDL_FRAGMENT_BYTES);
        for index in 0..fragments {
            let offset = index * BDL_FRAGMENT_BYTES;
            let remaining = total_bytes - offset;
            let length = remaining.min(BDL_FRAGMENT_BYTES);
            // Bit 0 is the BDL Interrupt-On-Completion flag (also the flag
            // QEMU's Intel HDA model raises in SD_STS bit 2 when consumed).
            let flags = if index + 1 == fragments { 1 } else { 0 };
            let base = self.dma.bdl_base + (index as u64) * 16;
            let address = self.dma.pcm_base + offset as u64;
            self.io.dma_write32(base, address as u32);
            self.io.dma_write32(base + 4, (address >> 32) as u32);
            self.io.dma_write32(base + 8, length as u32);
            self.io.dma_write32(base + 12, flags);
        }
        fragments
    }

    fn start_loaded(&mut self) -> Result<(), HdaError> {
        if self.source_len == 0 || self.source_len & 1 != 0 {
            return Err(HdaError::NoPcmData);
        }
        if self.playing {
            self.stop();
        }
        let selected = self.state.output();
        self.write_scaled_pcm();
        let fragments = self.fill_bdl();
        if fragments == 0 || fragments > BDL_ENTRIES {
            return Err(HdaError::NoPcmData);
        }
        self.total_bytes = (self.source_len * 2) as u32;
        let base = self.stream_base;
        self.reset_stream(base);
        self.io.write32(base + SD_CBL, self.total_bytes);
        self.io.write16(base + SD_LVI, (fragments - 1) as u16);
        self.io
            .write16(base + SD_FORMAT, STREAM_FORMAT_48K_STEREO_16 as u16);
        self.io.write32(base + SD_BDPL, self.dma.bdl_base as u32);
        self.io
            .write32(base + SD_BDPU, (self.dma.bdl_base >> 32) as u32);

        self.configure_path(selected, true)?;

        let control = ((STREAM_TAG as u32) << SD_CTL_STREAM_TAG_SHIFT) | SD_CTL_IOCE | SD_CTL_RUN;
        self.io.write32(base + SD_CTL, control);
        self.playing = true;
        Ok(())
    }

    fn reset_stream(&mut self, base: u16) {
        self.io.write32(base + SD_CTL, SD_CTL_STREAM_RESET);
        let mut waited = 0u32;
        while self.io.read32(base + SD_CTL) & SD_CTL_STREAM_RESET == 0 && waited < RESET_TIMEOUT_US
        {
            self.io.delay_us(WAIT_STEP_US);
            waited += WAIT_STEP_US;
        }
        self.io.write32(base + SD_CTL, 0);
        waited = 0;
        while self.io.read32(base + SD_CTL) & SD_CTL_STREAM_RESET != 0 && waited < RESET_TIMEOUT_US
        {
            self.io.delay_us(WAIT_STEP_US);
            waited += WAIT_STEP_US;
        }
    }
}
