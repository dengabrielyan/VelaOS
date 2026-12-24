use rustos_audio::state::{AudioState, DEFAULT_VOLUME};
use rustos_audio::wav::{decode_wav, generate_notification, generate_tone, WavError};
use rustos_audio::{PCM_MAX_SAMPLES, PCM_SAMPLE_RATE};

fn make_wav(channels: u16, rate: u32, bits: u16, format: u16, data: &[u8]) -> Vec<u8> {
    let block = channels * (bits / 8);
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * block as u32).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

#[test]
fn state_clamps_volume_and_preserves_selection_on_bad_index() {
    let mut state = AudioState::new();
    assert_eq!(state.volume(), DEFAULT_VOLUME);
    assert!(!state.muted());
    assert_eq!(state.output(), 0);
    assert_eq!(state.effective_percent(), DEFAULT_VOLUME);

    assert_eq!(state.set_volume(200), 100);
    assert_eq!(state.effective_percent(), 100);
    assert!(state.select_output(2, 3));
    assert_eq!(state.output(), 2);
    assert!(!state.select_output(3, 3));
    assert_eq!(state.output(), 2);
    state.set_muted(true);
    assert_eq!(state.effective_percent(), 0);
    state.set_muted(false);
    assert_eq!(state.effective_percent(), 100);
}

#[test]
fn wav_decode_duplicates_mono_and_preserves_samples() {
    let data = [1i16, 2, -3, 4]
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect::<Vec<_>>();
    let bytes = make_wav(1, PCM_SAMPLE_RATE, 16, 1, &data);
    let mut out = [0x7f_i16; 12];
    let info = decode_wav(&bytes, &mut out).unwrap();
    assert_eq!(info.channels, 1);
    assert_eq!(info.frames, 4);
    assert_eq!(info.output_samples, 8);
    assert_eq!(&out[..8], &[1, 1, 2, 2, -3, -3, 4, 4]);
    assert_eq!(&out[8..], &[0x7f; 4]);
}

#[test]
fn wav_decode_rejects_unsupported_and_malformed_inputs() {
    let stereo = make_wav(2, PCM_SAMPLE_RATE, 16, 1, &[0; 8]);
    let mut out = [0i16; 64];
    assert_eq!(decode_wav(b"", &mut out), Err(WavError::Truncated));
    assert_eq!(
        decode_wav(b"NOPE00000000", &mut out),
        Err(WavError::NotRiff)
    );
    let mut wrong_wave = stereo.clone();
    wrong_wave[8..12].copy_from_slice(b"AVI ");
    assert_eq!(decode_wav(&wrong_wave, &mut out), Err(WavError::NotWave));

    let rate = make_wav(2, 44_100, 16, 1, &[0; 8]);
    assert_eq!(
        decode_wav(&rate, &mut out),
        Err(WavError::UnsupportedFormat)
    );
    let eight_bit = make_wav(2, PCM_SAMPLE_RATE, 8, 1, &[0; 4]);
    assert_eq!(
        decode_wav(&eight_bit, &mut out),
        Err(WavError::UnsupportedFormat)
    );
    let float = make_wav(2, PCM_SAMPLE_RATE, 16, 3, &[0; 8]);
    assert_eq!(
        decode_wav(&float, &mut out),
        Err(WavError::UnsupportedFormat)
    );

    let mut truncated = stereo.clone();
    truncated.truncate(stereo.len() - 1);
    assert_eq!(decode_wav(&truncated, &mut out), Err(WavError::Truncated));

    let mut too_small = [0i16; 1];
    assert_eq!(decode_wav(&stereo, &mut too_small), Err(WavError::TooLarge));
}

#[test]
fn wav_decode_rejects_oversize_and_empty_data() {
    let empty = make_wav(2, PCM_SAMPLE_RATE, 16, 1, &[]);
    let mut out = [0i16; 8];
    assert_eq!(decode_wav(&empty, &mut out), Err(WavError::Empty));

    let frames = PCM_MAX_SAMPLES / 2 + 1;
    let data = vec![0u8; frames * 4];
    let bytes = make_wav(2, PCM_SAMPLE_RATE, 16, 1, &data);
    // Supplying an even larger caller buffer still respects the hard cap.
    let mut bigger = vec![0i16; PCM_MAX_SAMPLES + 2];
    assert_eq!(decode_wav(&bytes, &mut bigger), Err(WavError::TooLarge));
}

#[test]
fn generated_tone_and_notification_have_signal_edges_and_bounds() {
    let mut samples = [0i16; 20_000];
    let count = generate_tone(&mut samples, 1_000, 100).unwrap();
    assert_eq!(count, 9_600);
    assert_eq!(samples[0], 0);
    assert_eq!(samples[1], 0);
    let peak = samples[..count]
        .iter()
        .map(|v| (*v as i32).abs())
        .max()
        .unwrap();
    assert!(peak > 3_000 && peak <= 7_001);
    assert!(samples[..count].iter().any(|&v| v != 0));
    assert_eq!(
        generate_tone(&mut samples, 0, 10),
        Err(WavError::InvalidTone)
    );
    assert_eq!(
        generate_tone(&mut samples, 20_000, 10),
        Err(WavError::InvalidTone)
    );
    assert_eq!(
        generate_tone(&mut samples, 1_000, 0),
        Err(WavError::InvalidTone)
    );

    let mut notification = [0i16; 20_000];
    let count = generate_notification(&mut notification).unwrap();
    assert_eq!(count, (48_000 * 180 / 1000) * 2);
    assert_eq!(notification[0], 0);
    assert!(notification[..count].iter().any(|&v| v != 0));
    let mut tiny = [0i16; 8];
    assert_eq!(generate_notification(&mut tiny), Err(WavError::TooLarge));
}
