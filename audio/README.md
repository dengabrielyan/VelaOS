# `rustos-audio` — Intel HDA output for RustOS

`no_std`, zero-dependency audio crate and `kernel-v3` adapter for Intel HDA
playback. It performs real PCI discovery, HDA codec/CORB/RIRB command
processing, BDL/DMA stream setup and PCM playback in QEMU; no third-party
crates, heap allocation or guest-side threads are used.

## Layout

| Path | Purpose |
|---|---|
| `audio/src/hda.rs` | `HdaIo`, `DmaLayout`, `HdaController`, codec/path discovery, CORB/RIRB, BDL/stream control, volume/mute/output selection, capture attachment descriptors |
| `audio/src/wav.rs` | Bounded 48 kHz/16-bit mono/stereo WAV decoder, triangle tone and two-note notification generator |
| `audio/src/state.rs` | `AudioState` (volume, mute, output) and `DEFAULT_VOLUME = 50` |
| `audio/tests/` | Deterministic HDA register/codec emulator and WAV/state tests |
| `audio/qemu_audio_test.py` | Headless QEMU/OVMF text-kernel WAV test: signal, 100%/25% volume ratio, mute silence, absent HDA |
| `audio/qemu_settings_test.py` | Headless GUI test: opens Start -> Settings with virtio-tablet and verifies live volume/mute actions reach the HDA driver |
| `audio/tests/vm_audio_args.sh` | Host-only checks for `vm/audio.sh` modes, fallback and gain cap |
| `kernel-v3/src/audio.rs` | Kernel adapter: PCI probe, BAR0 mapping, static DMA, startup notification, status/diagnostics, GUI `AudioInfo`/`SystemAction` bridge, capture attachment publication |
| `vm/audio.sh` | Sourceable `RUSTOS_AUDIO_ARGS` with host-socket detection and safe fallback |

## Contract (summary)

- Controller: PCI class `04:03` (`ich9-intel-hda` / Intel HDA), BAR0 MMIO
  identity-mapped, bus mastering enabled. First codec is discovered via
  `STATESTS`; function groups and widgets are enumerated over CORB/RIRB.
- PCM: 48 kHz, stereo, signed 16-bit little-endian. BDL fragments are 4 KiB;
  the final BDL entry has IOC bit 0. `poll()` checks real `SD_STS.BCIS` and
  stops the stream, then reports `Completed` once. Buffers are 128 KiB inline
  (`65_536` samples, ~0.68 s); oversized WAVs fail with `TooLarge` without
  truncation.
- Outputs: discovered pin -> selector -> DAC paths, selectable by index. The
  kernel snapshot exposes `Intel HDA <pci vendor:device>`, output names,
  selected index, volume, mute and playback state; unavailable devices disable
  controls.
- Volume/mute: `0..=100` software PCM gain (default 50 aligned with shell-ui
  preferences); mute emits digital silence and stops an active stream
  immediately. New volume is applied when a stream starts.
- System notification: a bounded two-note chime is armed after probe and starts
  in the first `poll()` once the GUI/shell loop is running, so the splash cannot
  starve DMA completion.
- Capture: `capture_points()` / `audio::capture_status()` publish only
  read-only ADC attachment descriptors with `enabled = false`; no input stream,
  input pin or microphone capture is armed.

Public crate entry points: `rustos_audio::hda::{HdaController, HdaIo,
DmaLayout, HdaError, PlaybackStatus, OutputPath, CapturePoint, BDL_ENTRIES,
CORB_ENTRIES, RIRB_ENTRIES, PCM_MAX_SAMPLES, PCM_MAX_BYTES}`, `wav::{decode_wav,
decode_wav_into, generate_tone, generate_tone_into, generate_notification,
generate_notification_into, WavError, WavInfo}`, `state::{AudioState,
DEFAULT_VOLUME}`.

Kernel entry points in `kernel-v3/src/audio.rs`: `init`, `poll`,
`startup_notification`, `play_notification`, `set_volume`, `set_muted`,
`select_output`, `status`, `capture_status`, `write_status` and (feature `gui`)
`system_audio_info`, `apply_system_action`.

## Safe QEMU audio and `RUSTOS_AUDIO_ARGS`

Source [vm/audio.sh](../vm/audio.sh) and append `"${RUSTOS_AUDIO_ARGS[@]}"`
to QEMU. Available modes:

| `RUSTOS_AUDIO_MODE` | Behavior |
|---|---|
| `auto` (default interactive) | Use host PipeWire or PulseAudio only if its UNIX socket is reachable, at quiet gain `out.volume=24` (capped at 48); otherwise `none` |
| `none` | Attach `ich9-intel-hda` + `hda-output` with `-audiodev none` (silent) |
| `wav` | Attach HDA and write a virtual WAV to `RUSTOS_AUDIO_WAV` (requires writable existing parent, non-symlink path; otherwise `none`) |
| `off` | No HDA devices at all (no-card test) |

Additional variables:

- `RUSTOS_AUDIO_HOST_BACKEND=pipewire|pa|auto|none` — restrict host backend;
  missing socket always falls back to `none`.
- `RUSTOS_AUDIO_HOST_VOLUME=0..48` — host voice gain (default 24).
- `RUSTOS_AUDIO_GUEST_CONFIG="volume=50;mute=0;output=0;notify=1"` — optional
  `-fw_cfg name=opt/rustos/audio,string=...` guest startup config.

Automated tests use only `none`, `wav` or `off`; they never open a host sound
server. Headless `vm/run-rustos-vm.sh` defaults `RUSTOS_AUDIO_MODE=none`.

## Integration

Release connected `rustos-audio` in `kernel-v3/Cargo.toml`,
`kernel-v3/src/main.rs`, `kernel.rs` (`init`, `startup_notification`,
`run_shell` `poll`) and `gui.rs` (`poll`, `set_audio(system_audio_info())`,
`load_settings`, `take_system_action` -> `apply_system_action`), and applied
`.wave-mvp/audio/patches/release-integration.patch`: both launchers now source
`RUSTOS_AUDIO_ARGS` (with silent headless fallback). The patch file remains
as a precise record for older trees.

## Reproducible verification

From the repository root:

```sh
cargo test --manifest-path audio/Cargo.toml
cargo clippy --manifest-path audio/Cargo.toml --all-targets -- -D warnings
cargo build --manifest-path audio/Cargo.toml --release --target x86_64-unknown-uefi
./audio/tests/vm_audio_args.sh
```

Text-kernel QEMU scenarios (signal/volume/mute/no-card; virtual WAV only):

```sh
python3 audio/qemu_audio_test.py \
  --workspace /tmp/<isolated-copy> \
  --kernel /tmp/<isolated-copy>/kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi
```

GUI Settings scenario (requires a `--features uefi,gui` EFI):

```sh
python3 audio/qemu_settings_test.py \
  --workspace /tmp/<isolated-copy> \
  --kernel /tmp/<isolated-copy>/kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi \
  --artifacts .wave-mvp/audio/artifacts/gui-settings
```

Expected serial markers for QEMU runs:

- with HDA: `[audio] READY: Intel HDA ...`, `[audio] output 0: ...`,
  `[audio] capture: no input stream armed, no input pin enabled`,
  `[audio] notification start: ...`, `[audio] playback complete`;
- without HDA: `[audio] NO-CARD: no Intel HDA controller (class 04:03); audio unavailable`,
  no READY/start/complete and clean shutdown;
- Settings controls: `[audio] volume=55% muted=false`, `[audio] volume=55% muted=true`,
  `[audio] volume=50% muted=true`, `[audio] volume=50% muted=false`.

Observed results are recorded in `.wave-mvp/audio/report.md`.

## Limits / not implemented

- Polled operation (no HDA CPU IRQ/MSI); one first discovered codec; at most
  8 output pin paths and 4 advertised capture points; 48 kHz S16 stereo only.
- Bounded 128 KiB PCM source (~0.68 s), intended for short notifications and
  bounded WAV clips; longer files are rejected.
- Volume/mute are software PCM scaling; codec amplifier gain registers are not
  reprogrammed. Volume changes take effect on the next playback start; mute
  stops an active stream immediately.
- Real HDA microphone capture/ADC streams are deliberately not armed; capture
  is published only as disabled attachment points for the capture subsystem.
- Physical HDA hardware and audible host output were not tested; automated
  verification uses QEMU's virtual WAV backend and silences host output by
  default. No physical `/dev/snd` or microphone is touched.

