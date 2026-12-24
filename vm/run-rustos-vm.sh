#!/usr/bin/env bash
# Boot RustOS in QEMU. Boot disk writes use a temporary snapshot.
# Usage:
#   ./run-rustos-vm.sh              # local Stage 2 build if available
#   ./run-rustos-vm.sh --headless   # serial console on stdout, no window
#   ./run-rustos-vm.sh physical     # explicitly use the installed disk
#   ./run-rustos-vm.sh image        # use a disk image only
set -euo pipefail

HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
STAGED_IMG="${RUSTOS_STAGED_IMG:-/run/media/${USER:-user}/RustOS/rustos.img}"
DESKTOP_IMG="$HERE/../stage2-qa/dist/rustos-stage2.img"
LOCAL_IMG="$HERE/../tools/dist/rustos.img"
OVMF="${RUSTOS_OVMF:-/usr/share/ovmf/OVMF.fd}"
ACCEL="${RUSTOS_ACCEL:-kvm}"

case "$ACCEL" in
    kvm|tcg) ;;
    *) echo "run-rustos-vm: invalid RUSTOS_ACCEL=$ACCEL (expected kvm or tcg)" >&2; exit 2 ;;
esac

HEADLESS=0
MODE="${RUSTOS_VM_MODE:-auto}"
for arg in "$@"; do
    case "$arg" in
        --headless|-d) HEADLESS=1 ;;
        physical|image) MODE="$arg" ;;
        -h|--help)
            sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) echo "run-rustos-vm: unknown argument: $arg" >&2; exit 2 ;;
    esac
done

[[ -f $OVMF ]] || { echo "run-rustos-vm: OVMF not found at $OVMF" >&2; exit 1; }
command -v qemu-system-x86_64 >/dev/null || { echo "run-rustos-vm: qemu-system-x86_64 not found" >&2; exit 1; }

DISK=""
MODE_DESC=""
if [[ $MODE == auto || $MODE == image ]] && [[ -r $DESKTOP_IMG ]]; then
    DISK="$DESKTOP_IMG"
    MODE_DESC="Stage 2 image $DISK (snapshot overlay)"
elif [[ $MODE == physical && -b /dev/sda && -r /dev/sda ]]; then
    DISK=/dev/sda
    MODE_DESC="physical disk /dev/sda (snapshot overlay)"
elif [[ $MODE == physical ]]; then
    echo "run-rustos-vm: /dev/sda is unavailable" >&2
    exit 1
elif [[ $MODE == image || $MODE == auto ]]; then
    for candidate in "$STAGED_IMG" "$LOCAL_IMG"; do
        if [[ -r $candidate ]]; then
            DISK="$candidate"
            MODE_DESC="image $candidate (snapshot overlay)"
            break
        fi
    done
fi

if [[ -z $DISK ]]; then
    echo "run-rustos-vm: no bootable disk found (/dev/sda or RustOS image)" >&2
    exit 1
fi

if (( HEADLESS )); then
    # Headless acceptance defaults to no NIC unless the caller explicitly asks
    # for a network profile (RUSTOS_NET_MODE=nat/tap/bridge).
    : "${RUSTOS_NET_MODE:=off}"
    # Headless runs stay silent unless RUSTOS_AUDIO_MODE explicitly requests
    # a host server or a virtual WAV capture.
    : "${RUSTOS_AUDIO_MODE:=none}"
fi
if [[ ! -r $HERE/network.sh ]]; then
    echo "run-rustos-vm: missing $HERE/network.sh" >&2
    exit 1
fi
source "$HERE/network.sh"
source "$HERE/capture.sh"
source "$HERE/audio.sh"

QEMU=(qemu-system-x86_64
    -name "RustOS VM"
    -machine q35
    -accel "$ACCEL"
    -m 512M
    -smp "${RUSTOS_SMP:-1}"
    -bios "$OVMF"
    -drive "file=$DISK,format=raw,if=ide,index=0,snapshot=on,cache=none"
    "${RUSTOS_NET_ARGS[@]}"
    "${RUSTOS_CAPTURE_ARGS[@]}"
    "${RUSTOS_AUDIO_ARGS[@]}")

if [[ "$DISK" == "$DESKTOP_IMG" ]]; then
    source "$HERE/home.sh"
    QEMU+=("${RUSTOS_HOME_ARGS[@]}")
    source "$HERE/exchange.sh"
    QEMU+=("${RUSTOS_SHARE_ARGS[@]}")
fi

if (( HEADLESS )); then
    exec "${QEMU[@]}" -display none -serial stdio -no-reboot
fi

STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/rustos-vm"
mkdir -p "$STATE_DIR"
LOG="$STATE_DIR/serial.log"
PERF_LOG="$STATE_DIR/perf-host.log"
QEMU_LOG="$STATE_DIR/qemu.log"
printf 'RustOS VM: booting from %s\nnetwork: %s\nserial log: %s\nperformance log: %s\n' \
    "$MODE_DESC" "$RUSTOS_NET_DESC" "$LOG" "$PERF_LOG" >&2
source "$HERE/display.sh"
if [[ "$DISK" != "$DESKTOP_IMG" ]]; then RUSTOS_POINTER_ARGS=(); fi

# SDL/QEMU itself uses Ctrl+Alt+F.  Add Alt+Enter for the user while this VM
# exists, using an X11 global binding only for the active guest window.  The
# bridge exits with QEMU and never persists as a desktop-wide daemon.
"${QEMU[@]}" "${RUSTOS_POINTER_ARGS[@]}" -display "$RUSTOS_DISPLAY" -serial "file:$LOG" 2>>"$QEMU_LOG" &
QEMU_PID=$!
BRIDGE_PID=""
BRIDGE_RC=""
PERF_PID=""
if command -v python3 >/dev/null 2>&1 && [[ -r "$HERE/perf_monitor.py" ]]; then
    python3 "$HERE/perf_monitor.py" --pid "$QEMU_PID" --output "$PERF_LOG" --serial "$LOG" >/dev/null 2>&1 &
    PERF_PID=$!
fi
cleanup_fullscreen_bridge() {
    if [[ -n "$PERF_PID" ]]; then
        kill "$PERF_PID" 2>/dev/null || true
        wait "$PERF_PID" 2>/dev/null || true
        PERF_PID=""
    fi
    if [[ -n "$BRIDGE_PID" ]]; then
        kill "$BRIDGE_PID" 2>/dev/null || true
        wait "$BRIDGE_PID" 2>/dev/null || true
        BRIDGE_PID=""
    fi
    if [[ -n "$BRIDGE_RC" ]]; then
        rm -f -- "$BRIDGE_RC"
        BRIDGE_RC=""
    fi
}
forward_vm_stop() {
    cleanup_fullscreen_bridge
    kill -TERM "$QEMU_PID" 2>/dev/null || true
    wait "$QEMU_PID" 2>/dev/null || true
    exit 143
}
trap cleanup_fullscreen_bridge EXIT
trap forward_vm_stop INT TERM
if [[ ${RUSTOS_FULLSCREEN_SHORTCUT:-1} != 0 && ${SDL_VIDEODRIVER:-} == x11 && -n ${DISPLAY:-} ]]; then
    if command -v xbindkeys >/dev/null 2>&1 && command -v xdotool >/dev/null 2>&1 && [[ -x "$HERE/fullscreen_shortcut.sh" ]]; then
        BRIDGE_RC=$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/rustos-vm-keys.XXXXXX")
        printf '"%s/fullscreen_shortcut.sh" "%s"\n  Alt+Return\n' "$HERE" "$QEMU_PID" > "$BRIDGE_RC"
        xbindkeys -n -f "$BRIDGE_RC" >/dev/null 2>&1 &
        BRIDGE_PID=$!
    fi
fi
wait "$QEMU_PID"
status=$?
cleanup_fullscreen_bridge
trap - EXIT INT TERM
exit "$status"
