# rustos-capture

`rustos-capture` is the `no_std`, allocation-free capture core of RustOS.
It owns the privacy policy (every link starts off and only an explicit
`start` enables it), native PCM/WAV recording on top of an audio-controller
seam, and the USB Video Class (UVC 1.1) class driver on top of a USB transport
seam.

## Modules

| Module | Responsibility |
|---|---|
| `state` | `LinkState`, `SourceKind`, `Verification` (`transport verified` / `parser tested` / `hardware untested`), `PcmFormat`, `CaptureError`. |
| `pcm` | `WavRecorder`, `PcmRing`, deterministic `SyntheticPcmSource`, `VirtualPcmController`, `AudioCaptureController`, `AudioCaptureSession`. |
| `jpeg` | SOI/EOI/SOF walker and dimension validation for captured MJPEG frames. |
| `uvc` | UVC 1.0/1.1 descriptor parsing, frame/format selection, Probe/Commit (34 bytes), setup packet construction. |
| `payload` | UVC payload header parsing and `FrameAssembler` (FID, EOF, PTS, SCR, ERR, overflow accounting). |
| `video` | `VideoCaptureController` and `VideoPreviewSession`. |
| `uvc_camera` | `UvcCamera` class driver, `UvcTransport`, and `VirtualUvcTransport` over recorded JPEG frames. |
| `args` | Strict parser for `opt/rustos/capture` (`key=value,...`). Any error keeps everything off. |
| `fwcfg` | QEMU fw_cfg file-directory decoding. |
| `status` | `CaptureStatus` snapshot and bounded `StatusLines` for system properties. |
| `selftest` | Deterministic virtual end-to-end selftest used by host tests and the kernel adapter. |

## Privacy contract

* `AudioCaptureSession::new` and `VideoPreviewSession::new` do not touch the
  controller or transport. `poll` before `start` returns idle.
* `start` is the explicit enable; `stop` stops and releases the link and
  clears the indicator. Link errors also release and clear the indicator.
* The kernel adapter exposes `microphone_indicator` / `camera_indicator` true
  only while a session is active.
* No host camera, microphone or sound device is opened by the tests or by
  `vm/capture.sh`. `usb-host` is never used.

## Kernel adapter

`kernel-v3/src/capture.rs` reads the optional fw_cfg file `opt/rustos/capture`
through `vm/capture.sh` (`RUSTOS_CAPTURE_ARGS`, `RUSTOS_CAPTURE_MODE`), then
exposes:

* `init()`, `poll()`, `release_all()`;
* `set_microphone(bool)`, `set_camera_preview(bool)`;
* `status() -> CaptureStatus`, `status_lines() -> StatusLines`;
* `availability() -> CaptureAvailability`;
* `system_capture_info() -> rustos_gui::system::CaptureInfo`;
* `bind_usb(&mut UsbService)` for the real UVC path over xHCI;
* `apply_system_action(SystemAction) -> bool` (GUI builds) or direct calls
  from `release`'s action dispatcher;
* diagnostics: `config_error()`, `last_selftest_report()`, `last_live_ok()`.

Sources and verification levels:

| Source | Transport | Verification level |
|---|---|---|
| `audio=virtual` | `VirtualPcmController` synthetic 440 Hz PCM, 48 kHz stereo S16 WAV | transport verified for the virtual path; never claimed as hardware |
| `audio=hda` | `rustos-audio` advertises read-only ADC points and arms no input stream | `hardware untested`; enable is refused with `NotAvailable` |
| `video=virtual` | recorded UVC descriptors + recorded JPEG frames through real parser/Probe/Commit/assembler/JPEG validation | parser and virtual transport verified; never claimed as hardware |
| `video=uvc` | `bind_usb` + `UsbService` control/alt-setting/isochronous transport when a UVC device is enumerated | `hardware untested`; refused if no UVC device is present |

UVC support is currently UVC 1.0/1.1 (34-byte Probe/Commit). UVC 1.5
48-byte control payloads are not negotiated yet.

## Static fixtures

`tools/gen_fixtures.py` regenerates `testdata/uvc_descriptors.bin` (real USB
configuration descriptor set with IAD, VC header subtype `0x01`, camera
terminal, processing unit, streaming output terminal, interrupt endpoint,
MJPEG 64x48 and 320x240 frames, YUY2 64x48 frame and isochronous IN endpoint
`0x81`) and two recorded 64x48 baseline JPEG frames (`frame_64x48.jpg` CRC-32
`0x8695e28c`, `frame_64x48_b.jpg` CRC-32 `0x8c3b5f19`).

## Safety harness

* `tools/qemu_test.py` runs isolated QEMU+OVMF scenarios using
  `vm/capture.sh`: `off`, `virtual`, `virtual-test`, `hda-silent`, `bad-args`,
  both text and GUI kernels. Every run creates its own temp boot image,
  uses `snapshot=on`, `-net none`, `-display none`, and never passes a host
  device.
* `tools/gui_settings_test.py` drives the real Settings window with monitor
  key events to toggle microphone and camera and checks start/release
  serial evidence plus screendumps. (Pending final run after the code-only
  phase; see `.wave-mvp/capture/report.md`.)

## Known limits

* Physical microphone and camera are `hardware untested`; no real device was
  attached. HDA input requires an audio-side capture stream implementation.
* Real UVC requires a device enumerated by the xHCI stack; QEMU has no UVC
  model in this setup, so only the virtual transport was exercised end to
  end. The kernel transport supports UVC 1.0/1.1 (34-byte Probe/Commit) over
  isochronous IN endpoints; non-iso (bulk) streaming endpoints are rejected
  with `Unsupported` before negotiation.
* Status/indicator is visible in Settings and System Properties rows; a
  persistent taskbar indicator outside those windows is a shell-ui change
  requested in `.wave-mvp/shell-ui/inbox/capture.md`.
