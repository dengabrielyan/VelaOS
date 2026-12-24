#!/usr/bin/env bash
# Invoked by the temporary xbindkeys bridge for the lifetime of one VM.
set -u
qemu_pid=${1:?missing QEMU pid}
command -v xdotool >/dev/null 2>&1 || exit 0

# Focus the guest window without disturbing unrelated windows, then send
# QEMU's own full-screen host chord.  SDL_VIDEODRIVER=x11 is selected by
# display.sh so this works on KDE Wayland through XWayland as well.
window=$(xdotool search --onlyvisible --pid "$qemu_pid" 2>/dev/null | head -n 1 || true)
if [[ -n "$window" ]]; then
    xdotool key --window "$window" --clearmodifiers ctrl+alt+f 2>/dev/null || true
else
    xdotool key --clearmodifiers ctrl+alt+f 2>/dev/null || true
fi
