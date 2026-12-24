#!/usr/bin/env bash
# Virtual capture configuration for RustOS QEMU runs.
#
# Source this file before building the QEMU command line:
#
#     source vm/capture.sh
#     qemu-system-x86_64 ... "${RUSTOS_CAPTURE_ARGS[@]}" ...
#
# RUSTOS_CAPTURE_ARGS is a bash array of QEMU arguments. The only thing it
# adds is a QEMU fw_cfg string named opt/rustos/capture, which the kernel
# reads in kernel-v3/src/capture.rs. Nothing is attached to a host camera,
# microphone or sound card, and no USB passthrough (-usb-host) is ever used.
#
# RUSTOS_CAPTURE_MODE selects the virtual setup:
#   off           (default) no QEMU changes; guest capture stays off
#   virtual       virtual PCM + virtual UVC configured, capture OFF until an
#                 explicit enable (interactive / API use)
#   virtual-test  virtual sources plus selftest=1 (boot-time virtual selftest)
#   hda-silent    QEMU Intel HDA with a silent (none) audio backend and an
#                 hda-micro codec; no host audio driver is opened. The guest
#                 is configured with audio=hda,video=off,selftest=1 to verify
#                 the honest "HDA present, input stream not armed" refusal.
#
# RUSTOS_CAPTURE_GUEST_ARGS overrides the guest key=value string. Supported
# keys (see capture/src/args.rs): audio=off|virtual|hda,
# video=off|virtual|uvc, selftest=0|1, pcm_ms=10..5000, frames=1..1000,
# wav_kb=8..1024.

RUSTOS_CAPTURE_MODE=${RUSTOS_CAPTURE_MODE:-off}
RUSTOS_CAPTURE_VIRTUAL_ARGS="audio=virtual,video=virtual,selftest=1,pcm_ms=100,frames=3,wav_kb=64"
# Preserve a caller-provided guest configuration before clearing our outputs.
_rustos_capture_guest_override=${RUSTOS_CAPTURE_GUEST_ARGS:-}
RUSTOS_CAPTURE_ARGS=()
RUSTOS_CAPTURE_GUEST_ARGS=""
RUSTOS_CAPTURE_DEVICE_ARGS=()

case "$RUSTOS_CAPTURE_MODE" in
    off)
        ;;
    virtual)
        RUSTOS_CAPTURE_GUEST_ARGS=${_rustos_capture_guest_override:-audio=virtual,video=virtual,selftest=0}
        ;;
    virtual-test)
        RUSTOS_CAPTURE_GUEST_ARGS=${_rustos_capture_guest_override:-$RUSTOS_CAPTURE_VIRTUAL_ARGS}
        ;;
    hda-silent)
        RUSTOS_CAPTURE_DEVICE_ARGS=(
            -audiodev "none,id=rustos_cap_audio"
            -device "intel-hda,id=rustos_cap_hda"
            -device "hda-micro,audiodev=rustos_cap_audio"
        )
        RUSTOS_CAPTURE_GUEST_ARGS=${_rustos_capture_guest_override:-audio=hda,video=off,selftest=1}
        ;;
    *)
        echo "vm/capture.sh: unknown RUSTOS_CAPTURE_MODE=$RUSTOS_CAPTURE_MODE" >&2
        echo "expected: off | virtual | virtual-test | hda-silent" >&2
        return 1 2>/dev/null || exit 1
        ;;
esac

if [[ -n "$RUSTOS_CAPTURE_GUEST_ARGS" ]]; then
    # QEMU option values escape commas by doubling them.
    escaped=${RUSTOS_CAPTURE_GUEST_ARGS//,/,,}
    RUSTOS_CAPTURE_ARGS=(-fw_cfg "name=opt/rustos/capture,string=${escaped}")
fi

if [[ -n "${RUSTOS_CAPTURE_ARGS[*]:-}" ]]; then
    RUSTOS_CAPTURE_ARGS=("${RUSTOS_CAPTURE_DEVICE_ARGS[@]}" "${RUSTOS_CAPTURE_ARGS[@]}")
elif [[ ${#RUSTOS_CAPTURE_DEVICE_ARGS[@]} -gt 0 ]]; then
    RUSTOS_CAPTURE_ARGS=("${RUSTOS_CAPTURE_DEVICE_ARGS[@]}")
fi

# Hard safety check: virtual capture setups must never reference a host
# microphone, camera or audio backend.
for arg in "${RUSTOS_CAPTURE_ARGS[@]}"; do
    case "$arg" in
        *usb-host*|*alsa*|*pipewire*|*pulse*|*pa,*|*"pa,id="*|*sdl*|*oss*|*jack*|*/dev/video*|*/dev/snd*)
            echo "vm/capture.sh: refusing unsafe host device argument: $arg" >&2
            RUSTOS_CAPTURE_ARGS=()
            return 1 2>/dev/null || exit 1
            ;;
    esac
done
