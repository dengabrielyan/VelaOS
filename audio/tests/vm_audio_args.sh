#!/usr/bin/env bash
# Host-only checks for vm/audio.sh. Uses private AF_UNIX sockets under a fresh
# temporary runtime directory; never opens the real host sound server.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
tmp=$(mktemp -d /tmp/rustos-audio-args.XXXXXX)
cleanup() {
    if [[ -n ${fake_pid:-} ]]; then
        kill "$fake_pid" 2>/dev/null || true
        wait "$fake_pid" 2>/dev/null || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT

make_socket() {
    local path=$1
    python3 - "$path" <<'PY' &
import os, socket, sys, time
path = sys.argv[1]
os.makedirs(os.path.dirname(path), exist_ok=True)
try:
    os.unlink(path)
except FileNotFoundError:
    pass
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(path)
s.listen(1)
time.sleep(30)
PY
    fake_pid=$!
    for _ in $(seq 1 100); do
        [[ -S $path ]] && return 0
        sleep 0.02
    done
    echo "socket helper did not create $path" >&2
    exit 1
}

load_args() {
    # shellcheck disable=SC1091
    source "$root/vm/audio.sh"
}

empty="$tmp/empty"
mkdir -p "$empty"
XDG_RUNTIME_DIR="$empty" PIPEWIRE_RUNTIME_DIR="$empty" PULSE_SERVER="" RUSTOS_AUDIO_MODE=auto load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == none ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" none,id=rustos_audio "* ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" ich9-intel-hda "* ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" hda-output,audiodev=rustos_audio "* ]]

RUSTOS_AUDIO_MODE=off load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == off && ${#RUSTOS_AUDIO_ARGS[@]} -eq 0 ]]

RUSTOS_AUDIO_MODE=none load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == none ]]

RUSTOS_AUDIO_MODE=wav RUSTOS_AUDIO_WAV="$tmp/output.wav" load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == wav ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" wav,id=rustos_audio,path=$tmp/output.wav,out.frequency=48000,out.channels=2,out.format=s16 "* ]]

RUSTOS_AUDIO_MODE=wav RUSTOS_AUDIO_WAV="$tmp/missing/out.wav" load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == none ]]

RUSTOS_AUDIO_MODE=none RUSTOS_AUDIO_GUEST_CONFIG="volume=25;mute=1" load_args
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" -fw_cfg name=opt/rustos/audio,string=volume=25;mute=1 "* ]]

# Fake PipeWire socket under our private runtime directory.
pipe_runtime="$tmp/pipe"
make_socket "$pipe_runtime/pipewire-0"
XDG_RUNTIME_DIR="$pipe_runtime" PIPEWIRE_RUNTIME_DIR="$pipe_runtime" PULSE_SERVER="" \
    RUSTOS_AUDIO_MODE=auto load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == pipewire ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" pipewire,id=rustos_audio,out.frequency=48000,out.channels=2,out.format=s16,out.volume=24 "* ]]

XDG_RUNTIME_DIR="$pipe_runtime" PIPEWIRE_RUNTIME_DIR="$pipe_runtime" PULSE_SERVER="" \
    RUSTOS_AUDIO_MODE=host RUSTOS_AUDIO_HOST_VOLUME=999 load_args
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *",out.volume=24 "* ]]

XDG_RUNTIME_DIR="$pipe_runtime" PIPEWIRE_RUNTIME_DIR="$pipe_runtime" PULSE_SERVER="" \
    RUSTOS_AUDIO_MODE=host RUSTOS_AUDIO_HOST_VOLUME=32 load_args
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *",out.volume=32 "* ]]

kill "$fake_pid" 2>/dev/null || true
wait "$fake_pid" 2>/dev/null || true
fake_pid=

# Fake PulseAudio native socket only: auto falls back from absent PipeWire to pa.
pulse_runtime="$tmp/pulse-runtime"
make_socket "$pulse_runtime/pulse/native"
XDG_RUNTIME_DIR="$pulse_runtime" PIPEWIRE_RUNTIME_DIR="$pulse_runtime" PULSE_SERVER="" \
    RUSTOS_AUDIO_MODE=auto load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == pa ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" pa,id=rustos_audio,out.frequency=48000,out.channels=2,out.format=s16,out.volume=24 "* ]]

# Explicitly requesting the unavailable PipeWire backend is a safe none fallback.
XDG_RUNTIME_DIR="$pulse_runtime" PIPEWIRE_RUNTIME_DIR="$pulse_runtime" PULSE_SERVER="" \
    RUSTOS_AUDIO_MODE=host RUSTOS_AUDIO_HOST_BACKEND=pipewire load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == none ]]
[[ " ${RUSTOS_AUDIO_ARGS[*]} " == *" none,id=rustos_audio "* ]]

RUSTOS_AUDIO_MODE=bogus load_args
[[ $RUSTOS_AUDIO_ACTIVE_BACKEND == none ]]

echo "PASS vm/audio.sh: auto fallback, isolated PipeWire/Pulse selection, low gain, wav/none/off"
