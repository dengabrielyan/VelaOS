# RustOS VM

The RustOS VM desktop shortcut invokes `vm/run-rustos-vm.sh`. QEMU boots the
local `stage2-qa/dist/rustos-stage2.img` under OVMF, with KVM when available
and TCG otherwise. The guest sees a read-only FAT32 volume. QEMU directs
boot-disk writes to a temporary snapshot. The launcher falls back to older
staged images only if the local build is absent. Physical boot requires
explicitly selecting the legacy `physical` mode.

## Persistent desktop

The local Stage 2 launcher and `kernel-v3/run-gui.sh` share a dedicated data
image. The default is `$XDG_DATA_HOME/rustos-vm/home.img`, with
`~/.local/share` as the XDG fallback. The launcher creates a sparse 8 MiB
file with mode 0600 and the RUSTHOME marker. A different size, wrong marker,
symlink, hard link or special file causes startup to abort. The guest mounts
only that marked virtio-blk device. Files and folders are stored as two
alternating, checksummed tree images. Back up the image while QEMU is off.
The writable file data limit is currently 48 KiB shared between 128 entries.

```sh
./vm/run-rustos-vm.sh image
RUSTOS_HOME_IMAGE=off ./vm/run-rustos-vm.sh image
RUSTOS_HOME_IMAGE="$HOME/.local/share/rustos-vm/test.img" ./vm/run-rustos-vm.sh image
```

The second command uses session-only storage. In the third command the new
profile cannot overwrite the default desktop. Avoid opening one writable
image in multiple VMs at once.

## Input

SDL starts full screen with its host cursor hidden. The virtio tablet reports
absolute positions, including screen corners. Ctrl+Alt+G releases the QEMU
grab. Set `RUSTOS_POINTER=relative` for PS/2 only or
`RUSTOS_DISPLAY=sdl,gl=off,show-cursor=off` for a window. The
`--headless` option uses the serial console without SDL.
