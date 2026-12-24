# Shared interactive display for the desktop shortcut and the kernel launcher.
# SDL relative mode uses pointer lock on Wayland. Warping the host pointer
# back to the window centre is unreliable at desktop edges.
export SDL_MOUSE_RELATIVE_MODE_WARP=0
if [[ -z ${SDL_VIDEODRIVER:-} ]]; then
    if [[ -n ${RUSTOS_SDL_VIDEODRIVER:-} ]]; then
        export SDL_VIDEODRIVER=$RUSTOS_SDL_VIDEODRIVER
    elif [[ -n ${DISPLAY:-} ]]; then
        # XWayland gives predictable window discovery and the Alt+Enter
        # fullscreen bridge below; native Wayland remains available by env.
        export SDL_VIDEODRIVER=x11
    elif [[ -n ${WAYLAND_DISPLAY:-} ]]; then
        export SDL_VIDEODRIVER=wayland
    fi
fi
RUSTOS_POINTER_ARGS=()
if [[ ${RUSTOS_POINTER:-absolute} == absolute ]]; then
    RUSTOS_POINTER_ARGS=(-device virtio-tablet-pci)
fi
# Windowed is the safe default: the user can alt-tab and take host screenshots.
# Full screen is opt-in and never traps the desktop unexpectedly.
if [[ -n ${RUSTOS_DISPLAY:-} ]]; then
    :
elif [[ ${RUSTOS_FULLSCREEN:-0} == 1 || ${RUSTOS_FULLSCREEN:-0} == true ]]; then
    RUSTOS_DISPLAY=sdl,gl=off,show-cursor=off,full-screen=on
else
    RUSTOS_DISPLAY=sdl,gl=off,show-cursor=off
fi
