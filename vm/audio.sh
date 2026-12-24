# Sourceable QEMU audio arguments for RustOS.
#
#   source ../vm/audio.sh
#   qemu ... "${RUSTOS_AUDIO_ARGS[@]}"
#
# RUSTOS_AUDIO_MODE:
#   auto (default) - host PipeWire/PulseAudio when its own socket is reachable,
#                    otherwise the silent `none` backend (safe fallback)
#   host           - same selection as auto, explicitly requested
#   none           - attach HDA + hda-output but route it to QEMU's silent
#                    none backend (no host sound server is opened)
#   wav            - attach HDA and write a virtual WAV to RUSTOS_AUDIO_WAV;
#                    requires an existing writable parent and a non-symlink path
#   off            - add no HDA devices at all (absent-card test / no audio)
#
# Host server sockets are only probed; no mixer, device configuration or host
# audio setting is modified. QEMU 10.2's pipewire backend does not accept the
# old `out.volume` property, so only properties accepted by all supported host
# backends are passed here.

RUSTOS_AUDIO_ARGS=()
RUSTOS_AUDIO_ACTIVE_BACKEND=none

_rustos_audio_runtime_dir() {
    printf '%s\n' "${PIPEWIRE_RUNTIME_DIR:-${XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"
}

_rustos_audio_have_pipewire() {
    local runtime socket_path
    runtime=$(_rustos_audio_runtime_dir)
    socket_path="${runtime}/pipewire-0"
    [[ -S "$socket_path" && -r "$socket_path" && -w "$socket_path" ]]
}

_rustos_audio_have_pulse() {
    local server socket_path runtime
    server=${PULSE_SERVER:-}
    if [[ -n "$server" ]]; then
        [[ "$server" == unix:* ]] || return 1
        socket_path=${server#unix:}
        socket_path=${socket_path%%%*}
    else
        runtime=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
        socket_path="${runtime}/pulse/native"
    fi
    [[ -S "$socket_path" && -r "$socket_path" && -w "$socket_path" ]]
}

_rustos_audio_append_devices() {
    RUSTOS_AUDIO_ARGS+=(
        -audiodev "$1"
        -device ich9-intel-hda
        -device "hda-output,audiodev=rustos_audio"
    )
    if [[ -n ${RUSTOS_AUDIO_GUEST_CONFIG:-} ]]; then
        RUSTOS_AUDIO_ARGS+=(
            -fw_cfg "name=opt/rustos/audio,string=${RUSTOS_AUDIO_GUEST_CONFIG}"
        )
    fi
}

_rustos_audio_set_none() {
    RUSTOS_AUDIO_ACTIVE_BACKEND=none
    _rustos_audio_append_devices "none,id=rustos_audio"
}

_rustos_audio_init() {
    local mode requested wav parent backend
    mode=${RUSTOS_AUDIO_MODE:-${RUSTOS_AUDIO:-auto}}
    mode=${mode,,}

    case "$mode" in
        off)
            RUSTOS_AUDIO_ACTIVE_BACKEND=off
            return 0
            ;;
        none)
            _rustos_audio_set_none
            return 0
            ;;
        wav)
            wav=${RUSTOS_AUDIO_WAV:-}
            if [[ -z "$wav" || -L "$wav" || ! -d "$(dirname -- "$wav")" || ! -w "$(dirname -- "$wav")" ]]; then
                _rustos_audio_set_none
                return 0
            fi
            RUSTOS_AUDIO_ACTIVE_BACKEND=wav
            _rustos_audio_append_devices \
                "wav,id=rustos_audio,path=${wav},out.frequency=48000,out.channels=2,out.format=s16"
            return 0
            ;;
        auto|host)
            requested=${RUSTOS_AUDIO_HOST_BACKEND:-auto}
            requested=${requested,,}
            backend=""
            if [[ "$requested" == pipewire || "$requested" == auto ]]; then
                if _rustos_audio_have_pipewire; then
                    backend=pipewire
                fi
            fi
            if [[ -z "$backend" && ( "$requested" == pa || "$requested" == pulse || "$requested" == auto ) ]]; then
                if _rustos_audio_have_pulse; then
                    backend=pa
                fi
            fi
            if [[ -z "$backend" || "$requested" == none ]]; then
                _rustos_audio_set_none
                return 0
            fi
            RUSTOS_AUDIO_ACTIVE_BACKEND=$backend
            _rustos_audio_append_devices \
                "${backend},id=rustos_audio,out.frequency=48000,out.channels=2,out.format=s16"
            return 0
            ;;
        *)
            # Unknown mode: never open a host sound server.
            _rustos_audio_set_none
            return 0
            ;;
    esac
}

_rustos_audio_init
unset -f _rustos_audio_init _rustos_audio_set_none _rustos_audio_append_devices
unset -f _rustos_audio_have_pulse _rustos_audio_have_pipewire _rustos_audio_runtime_dir
