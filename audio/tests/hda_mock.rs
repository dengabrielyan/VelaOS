use rustos_audio::hda::{
    DmaLayout, HdaController, HdaError, HdaIo, PlaybackStatus, BDL_ENTRIES, CORB_ENTRIES,
    RIRB_ENTRIES,
};
use rustos_audio::{PCM_MAX_BYTES, PCM_SAMPLE_RATE};

const CORB_BASE: u64 = 0x1000_0000;
const RIRB_BASE: u64 = 0x1000_1000;
const BDL_BASE: u64 = 0x1000_2000;
const PCM_BASE: u64 = 0x1001_0000;
const SOURCE_BASE: u64 = 0x1003_0000;
const CORB_BYTES: u64 = (CORB_ENTRIES * 4) as u64;
const RIRB_BYTES: u64 = (RIRB_ENTRIES * 8) as u64;
const BDL_BYTES: u64 = (BDL_ENTRIES * 16) as u64;
const PCM_BYTES: u64 = PCM_MAX_BYTES as u64;
const SOURCE_BYTES: u64 = PCM_MAX_BYTES as u64;

const REG_GCAP: usize = 0x00;
const REG_GCTL: usize = 0x08;
const REG_STATESTS: usize = 0x0e;
const REG_CORBWP: usize = 0x48;
const REG_CORBRP: usize = 0x4a;
const REG_CORBCTL: usize = 0x4c;
const REG_CORBSIZE: usize = 0x4e;
const REG_RIRBWP: usize = 0x58;
const REG_RIRBSIZE: usize = 0x5e;
const REG_RINTCNT: usize = 0x5a;
const STREAM_BASE: usize = 0x100;
const REG_STREAM_LVI: usize = STREAM_BASE + 0x0c;
const REG_STREAM_FORMAT: usize = STREAM_BASE + 0x12;

struct MockIo {
    regs: [u8; 0x4000],
    corb: [u32; CORB_ENTRIES],
    rirb: [u64; RIRB_ENTRIES],
    bdl: [u32; BDL_ENTRIES * 4],
    pcm: [u8; PCM_MAX_BYTES],
    source: [u8; PCM_MAX_BYTES],
    rirb_wp: u8,
    corbrp_reset: bool,
    codec_present: bool,
    commands: [u32; 512],
    command_count: usize,
    pin_control: [u8; 256],
    stream_format: [u8; 256],
    stream_format_reg: u16,
    stream_id: [u8; 256],
    active_stream: Option<usize>,
    started: bool,
    started_tag: u32,
    started_fragments: u16,
}

impl MockIo {
    fn new() -> Self {
        let mut io = Self {
            regs: [0; 0x4000],
            corb: [0; CORB_ENTRIES],
            rirb: [0; RIRB_ENTRIES],
            bdl: [0; BDL_ENTRIES * 4],
            pcm: [0; PCM_MAX_BYTES],
            source: [0; PCM_MAX_BYTES],
            rirb_wp: 0,
            corbrp_reset: false,
            codec_present: true,
            commands: [0; 512],
            command_count: 0,
            pin_control: [0; 256],
            stream_format: [0; 256],
            stream_format_reg: 0,
            stream_id: [0; 256],
            active_stream: None,
            started: false,
            started_tag: 0,
            started_fragments: 0,
        };
        // GCAP = 0x4401: 64-bit, four input and four output streams.
        io.regs[REG_GCAP] = 0x01;
        io.regs[REG_GCAP + 1] = 0x44;
        io.regs[0x02] = 0; // VMIN
        io.regs[0x03] = 1; // VMAJ
        io.regs[REG_CORBSIZE] = 0x22;
        io.regs[REG_RIRBSIZE] = 0x22;
        io
    }

    fn get16(&self, offset: usize) -> u16 {
        u16::from_le_bytes([self.regs[offset], self.regs[offset + 1]])
    }

    fn get32(&self, offset: usize) -> u32 {
        u32::from_le_bytes([
            self.regs[offset],
            self.regs[offset + 1],
            self.regs[offset + 2],
            self.regs[offset + 3],
        ])
    }

    fn put16(&mut self, offset: usize, value: u16) {
        self.regs[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(&mut self, offset: usize, value: u32) {
        self.regs[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn is_stream_ctl(offset: usize) -> bool {
        (0x80..0x180).contains(&offset) && (offset - 0x80).is_multiple_of(0x20)
    }

    fn trigger_command(&mut self, index: usize) {
        let command = self.corb[index];
        self.commands[self.command_count % self.commands.len()] = command;
        self.command_count += 1;
        let response = self.codec_command(command);
        self.rirb[index] = (1u64 << 32) | response as u64;
        self.rirb_wp = index as u8;
        self.put16(REG_RIRBWP, index as u16);
    }

    fn codec_command(&mut self, command: u32) -> u32 {
        let codec = (command >> 28) & 0x0f;
        let nid = ((command >> 20) & 0xff) as u8;
        let verb = ((command >> 8) & 0x0fff) as u16;
        let payload = (command & 0xff) as u8;
        if !self.codec_present || codec != 0 {
            return 0;
        }
        match verb {
            0x0200 => self.stream_format[nid as usize] = payload,
            0x0706 => self.stream_id[nid as usize] = payload,
            0x0707 => self.pin_control[nid as usize] = payload,
            _ => {}
        }
        match (nid, verb, payload) {
            (0, 0x0f00, 0x00) => 0x8086_2668,
            (0, 0x0f00, 0x01) => 0x1af4_1100,
            (0, 0x0f00, 0x04) => (1 << 16) | 1, // one function group: node 1
            (1, 0x0f00, 0x05) => 1,             // audio function group
            (1, 0x0f00, 0x04) => (2 << 16) | 5, // widgets 2..=6
            (2 | 4, 0x0f00, 0x09) => 0x5,       // DAC
            (3 | 5, 0x0f00, 0x09) => (4 << 20) | 0x5, // output pin
            (6, 0x0f00, 0x09) => (1 << 20) | 0x3, // ADC (advertised only)
            (3, 0x0f00, 0x0c) => 1 << 4,
            (5, 0x0f00, 0x0c) => (1 << 4) | (1 << 3),
            (3, 0x0f00, 0x0e) => 1,
            (5, 0x0f00, 0x0e) => 1,
            (3, 0x0f1c, 0x00) => 0x0101_4010,
            (5, 0x0f1c, 0x00) => 0x0221_4020,
            (3, 0x0f02, 0x00) => 2,
            (5, 0x0f02, 0x00) => 4,
            _ => 0,
        }
    }

    fn complete_stream(&mut self) {
        if let Some(base) = self.active_stream.take() {
            let ctl = self.get32(base) & !0x2;
            self.put32(base, ctl);
            self.regs[base + 3] |= 1 << 2;
        }
    }

    fn bdl_entry(&self, index: usize) -> (u64, u32, u32) {
        let base = index * 4;
        let address = (self.bdl[base] as u64) | ((self.bdl[base + 1] as u64) << 32);
        (address, self.bdl[base + 2], self.bdl[base + 3])
    }

    fn pcm_sample(&self, index: usize) -> i16 {
        let offset = index * 2;
        i16::from_le_bytes([self.pcm[offset], self.pcm[offset + 1]])
    }

    fn pcm_peak(&self, samples: usize) -> i32 {
        (0..samples)
            .map(|i| self.pcm_sample(i) as i32)
            .map(i32::abs)
            .max()
            .unwrap_or(0)
    }
}

impl HdaIo for MockIo {
    fn read8(&mut self, offset: u16) -> u8 {
        self.regs[offset as usize]
    }

    fn write8(&mut self, offset: u16, value: u8) {
        self.regs[offset as usize] = value;
        if offset as usize == STREAM_BASE + 0x03 {
            self.regs[offset as usize] &= !value;
        }
    }

    fn read16(&mut self, offset: u16) -> u16 {
        self.get16(offset as usize)
    }

    fn write16(&mut self, offset: u16, value: u16) {
        let o = offset as usize;
        match o {
            REG_CORBWP => {
                self.put16(o, value);
                if self.regs[REG_CORBCTL] & 2 != 0 {
                    self.trigger_command((value & 0xff) as usize);
                }
            }
            REG_CORBRP => {
                self.corbrp_reset = value & 0x8000 != 0;
                let raw = if self.corbrp_reset { 0x8000 } else { 0 };
                self.put16(o, raw);
            }
            REG_RIRBWP => {
                if value & 0x8000 != 0 {
                    self.rirb_wp = 0;
                    self.regs[o] = 0;
                    self.regs[o + 1] = 0;
                } else {
                    self.put16(o, value);
                }
            }
            REG_RINTCNT => self.put16(o, value),
            REG_STREAM_LVI => self.put16(o, value),
            REG_STREAM_FORMAT => {
                self.put16(o, value);
                self.stream_format_reg = value;
            }
            _ => self.put16(o, value),
        }
    }

    fn read32(&mut self, offset: u16) -> u32 {
        let o = offset as usize;
        if (STREAM_BASE + 0x04..STREAM_BASE + 0x08).contains(&o)
            && self.active_stream == Some(STREAM_BASE)
        {
            return self.get32(STREAM_BASE + 0x08) / 2;
        }
        self.get32(o)
    }

    fn write32(&mut self, offset: u16, value: u32) {
        let o = offset as usize;
        if o == REG_GCTL {
            if value & 1 != 0 {
                self.put32(o, 1);
                self.put16(REG_STATESTS, if self.codec_present { 1 } else { 0 });
            } else {
                self.put32(o, 0);
                self.put16(REG_STATESTS, 0);
            }
            return;
        }
        if Self::is_stream_ctl(o) {
            if value & 0x1 != 0 {
                self.put32(o, 1);
                self.active_stream = None;
                return;
            }
            if self.get32(o) & 0x1 != 0 {
                self.put32(o, 0);
                return;
            }
            self.put32(o, value);
            if value & 0x2 != 0 {
                self.active_stream = Some(o);
                self.started = true;
                self.started_tag = (value >> 20) & 0x0f;
                self.started_fragments = self.get16(o + 0x0c);
            }
            return;
        }
        self.put32(o, value);
    }

    fn dma_read32(&mut self, address: u64) -> u32 {
        if (CORB_BASE..CORB_BASE + CORB_BYTES).contains(&address) {
            self.corb[((address - CORB_BASE) / 4) as usize]
        } else if (RIRB_BASE..RIRB_BASE + RIRB_BYTES).contains(&address) {
            let entry = self.rirb[((address - RIRB_BASE) / 8) as usize];
            entry as u32
        } else if (BDL_BASE..BDL_BASE + BDL_BYTES).contains(&address) {
            self.bdl[((address - BDL_BASE) / 4) as usize]
        } else if (PCM_BASE..PCM_BASE + PCM_BYTES).contains(&address) {
            let offset = (address - PCM_BASE) as usize;
            u32::from_le_bytes([
                self.pcm[offset],
                self.pcm[offset + 1],
                self.pcm[offset + 2],
                self.pcm[offset + 3],
            ])
        } else if (SOURCE_BASE..SOURCE_BASE + SOURCE_BYTES).contains(&address) {
            let offset = (address - SOURCE_BASE) as usize;
            u32::from_le_bytes([
                self.source[offset],
                self.source[offset + 1],
                self.source[offset + 2],
                self.source[offset + 3],
            ])
        } else {
            0
        }
    }

    fn dma_write32(&mut self, address: u64, value: u32) {
        if (CORB_BASE..CORB_BASE + CORB_BYTES).contains(&address) {
            self.corb[((address - CORB_BASE) / 4) as usize] = value;
        } else if (RIRB_BASE..RIRB_BASE + RIRB_BYTES).contains(&address) {
            let entry = (address - RIRB_BASE) / 8;
            self.rirb[entry as usize] = (self.rirb[entry as usize] & !0xffff_ffff) | value as u64;
        } else if (BDL_BASE..BDL_BASE + BDL_BYTES).contains(&address) {
            self.bdl[((address - BDL_BASE) / 4) as usize] = value;
        } else if (PCM_BASE..PCM_BASE + PCM_BYTES).contains(&address) {
            let offset = (address - PCM_BASE) as usize;
            self.pcm[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        } else if (SOURCE_BASE..SOURCE_BASE + SOURCE_BYTES).contains(&address) {
            let offset = (address - SOURCE_BASE) as usize;
            self.source[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    fn delay_us(&mut self, _microseconds: u32) {}
}

struct TestIo(Box<MockIo>);

impl HdaIo for TestIo {
    fn read8(&mut self, offset: u16) -> u8 {
        self.0.read8(offset)
    }
    fn write8(&mut self, offset: u16, value: u8) {
        self.0.write8(offset, value)
    }
    fn read16(&mut self, offset: u16) -> u16 {
        self.0.read16(offset)
    }
    fn write16(&mut self, offset: u16, value: u16) {
        self.0.write16(offset, value)
    }
    fn read32(&mut self, offset: u16) -> u32 {
        self.0.read32(offset)
    }
    fn write32(&mut self, offset: u16, value: u32) {
        self.0.write32(offset, value)
    }
    fn dma_read32(&mut self, address: u64) -> u32 {
        self.0.dma_read32(address)
    }
    fn dma_write32(&mut self, address: u64, value: u32) {
        self.0.dma_write32(address, value)
    }
    fn delay_us(&mut self, microseconds: u32) {
        self.0.delay_us(microseconds)
    }
}

fn layout() -> DmaLayout {
    DmaLayout {
        corb_base: CORB_BASE,
        rirb_base: RIRB_BASE,
        bdl_base: BDL_BASE,
        pcm_base: PCM_BASE,
        source_base: SOURCE_BASE,
    }
}

fn controller() -> HdaController<TestIo> {
    HdaController::new(TestIo(Box::new(MockIo::new())), layout()).unwrap()
}

#[test]
fn dma_layout_rejects_misalignment_and_overlap() {
    let mut bad = layout();
    bad.corb_base = CORB_BASE + 4;
    assert_eq!(bad.validate(), Err(HdaError::InvalidDmaLayout));

    bad = layout();
    bad.bdl_base = CORB_BASE + 128;
    assert_eq!(bad.validate(), Err(HdaError::InvalidDmaLayout));

    bad = layout();
    bad.pcm_base = 0;
    assert_eq!(bad.validate(), Err(HdaError::InvalidDmaLayout));
    assert_eq!(layout().validate(), Ok(()));
}

#[test]
fn init_enumerates_real_style_paths_and_disabled_capture_point() {
    let mut ctrl = controller();
    let info = ctrl.init().unwrap();

    assert_eq!(info.gcap, 0x4401);
    assert_eq!(info.version_major, 1);
    assert_eq!(info.input_streams, 4);
    assert_eq!(info.output_streams, 4);
    assert_eq!(info.codec_addr, 0);
    assert_eq!(info.vendor_id, 0x8086_2668);
    assert_eq!(info.outputs, 2);
    assert_eq!(info.selected_output, 0);

    let outputs = ctrl.outputs();
    assert_eq!(outputs.len(), 2);
    assert_eq!((outputs[0].pin_nid, outputs[0].dac_nid), (3, 2));
    assert_eq!(outputs[0].device, 1);
    assert_eq!(outputs[0].label(), "Speaker");
    assert_eq!((outputs[1].pin_nid, outputs[1].dac_nid), (5, 4));
    assert_eq!(outputs[1].device, 2);
    assert_eq!(outputs[1].label(), "Headphones");

    let capture = ctrl.capture_points();
    assert_eq!(capture.len(), 1);
    assert_eq!(capture[0].adc_nid, 6);
    assert!(!capture[0].enabled);
}

#[test]
fn missing_codec_is_reported_without_panic() {
    let mut io = MockIo::new();
    io.codec_present = false;
    let mut ctrl = HdaController::new(TestIo(Box::new(io)), layout()).unwrap();
    assert_eq!(ctrl.init(), Err(HdaError::NoCodec));
}

#[test]
fn tone_programs_bdl_pcm_stream_and_completes() {
    let mut ctrl = controller();
    ctrl.init().unwrap();

    ctrl.set_volume(100);
    let samples = ctrl.play_tone(1_000, 100).unwrap();
    assert_eq!(samples, 9_600);
    {
        let io = &mut ctrl.io_mut().0;
        assert!(io.started);
        assert_eq!(io.started_tag, 1);
        assert_eq!(io.stream_id[2] & 0xf0, 0x10);
        assert_eq!(io.stream_format[2], 0x11);
        assert_eq!(io.pin_control[3] & 0x40, 0x40);
        assert_eq!(io.started_fragments, 4); // LVI = five fragments - 1
        let mut total = 0u32;
        for index in 0..5 {
            let (address, length, flags) = io.bdl_entry(index);
            assert_eq!(address, PCM_BASE + total as u64);
            assert_eq!(length, if index == 4 { 19_200 - 4 * 4096 } else { 4096 });
            assert_eq!(flags & 1 != 0, index == 4);
            total += length;
        }
        assert_eq!(total, 19_200);
        assert!(io.pcm_peak(samples) > 1_000);
    }

    assert_eq!(
        ctrl.poll(),
        PlaybackStatus::Playing {
            position_bytes: 9_600,
            total_bytes: 19_200
        }
    );
    ctrl.io_mut().0.complete_stream();
    assert_eq!(ctrl.poll(), PlaybackStatus::Completed);
    assert_eq!(ctrl.poll(), PlaybackStatus::Idle);
}

#[test]
fn output_selection_routes_new_stream_to_second_dac() {
    let mut ctrl = controller();
    ctrl.init().unwrap();

    ctrl.select_output(1).unwrap();
    assert_eq!(ctrl.info().selected_output, 1);
    ctrl.play_tone(440, 40).unwrap();
    let io = &mut ctrl.io_mut().0;
    assert_eq!(io.stream_id[2], 0);
    assert_eq!(io.stream_id[4] & 0xf0, 0x10);
    assert_eq!(io.pin_control[3] & 0x40, 0x40);
    assert_eq!(io.pin_control[5] & 0x80, 0x80);
    assert_eq!(ctrl.select_output(2), Err(HdaError::InvalidOutput));
    assert_eq!(ctrl.info().selected_output, 1);
}

#[test]
fn volume_scales_pcm_and_mute_emits_digital_silence() {
    let mut ctrl = controller();
    ctrl.init().unwrap();

    ctrl.set_volume(100);
    let samples = ctrl.play_tone(1_000, 80).unwrap();
    let peak_100 = ctrl.io_mut().0.pcm_peak(samples);
    assert!(peak_100 > 5_000);
    ctrl.stop();

    ctrl.set_volume(25);
    let samples = ctrl.play_tone(1_000, 80).unwrap();
    let peak_25 = ctrl.io_mut().0.pcm_peak(samples);
    assert!(peak_25 > 1_000);
    assert!(peak_25 < peak_100 / 3);
    assert!((peak_25 * 4 - peak_100).abs() < 16);
    ctrl.stop();

    assert!(ctrl.set_muted(true));
    let samples = ctrl.play_tone(1_000, 80).unwrap();
    assert_eq!(ctrl.io_mut().0.pcm_peak(samples), 0);
    ctrl.stop();

    assert!(!ctrl.set_muted(false));
    ctrl.set_volume(100);
    let samples = ctrl.play_tone(1_000, 80).unwrap();
    assert!(ctrl.io_mut().0.pcm_peak(samples) > 5_000);
}

#[test]
fn muting_active_output_stops_it() {
    let mut ctrl = controller();
    ctrl.init().unwrap();
    ctrl.play_notification().unwrap();
    assert!(matches!(ctrl.poll(), PlaybackStatus::Playing { .. }));
    ctrl.set_muted(true);
    assert_eq!(ctrl.poll(), PlaybackStatus::Idle);
    assert!(!ctrl.io_mut().0.started || ctrl.io_mut().0.active_stream.is_none());
}

fn wav(channels: u16, rate: u32, frames: &[(i16, i16)]) -> Vec<u8> {
    let block = channels * 2;
    let data_len = frames.len() * block as usize;
    let mut bytes = Vec::with_capacity(44 + data_len);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * block as u32).to_le_bytes());
    bytes.extend_from_slice(&block.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &(left, right) in frames {
        bytes.extend_from_slice(&left.to_le_bytes());
        if channels == 2 {
            bytes.extend_from_slice(&right.to_le_bytes());
        }
    }
    bytes
}

#[test]
fn plays_decoded_stereo_wav_with_inline_samples() {
    let mut ctrl = controller();
    ctrl.init().unwrap();
    ctrl.set_volume(100);
    let mut frames = Vec::new();
    for i in 0..24_000u32 {
        let sample = ((i % 48) as i16 - 24) * 800;
        frames.push((sample, -sample));
    }
    let bytes = wav(2, PCM_SAMPLE_RATE, &frames);
    let info = ctrl.play_wav(&bytes).unwrap();
    assert_eq!(info.frames, 24_000);
    assert_eq!(info.output_samples, 48_000);
    assert_eq!(ctrl.io_mut().0.pcm_sample(0), -19_200);
    assert_eq!(ctrl.io_mut().0.active_stream, Some(STREAM_BASE));
}

#[test]
fn unsupported_wav_does_not_start_a_stream() {
    let mut ctrl = controller();
    ctrl.init().unwrap();
    let bytes = wav(2, 44_100, &[(10, -10); 24]);
    assert_eq!(
        ctrl.play_wav(&bytes),
        Err(HdaError::Wav(rustos_audio::WavError::UnsupportedFormat))
    );
    assert!(!ctrl.io_mut().0.started);
}
