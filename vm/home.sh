# Optional writable disk for the user's desktop. Never repurpose an existing
# image of another format. The boot volume keeps its own snapshot overlay.
RUSTOS_HOME_ARGS=()
if [[ ${RUSTOS_HOME_IMAGE:-} != off ]]; then
    RUSTOS_HOME_IMAGE=${RUSTOS_HOME_IMAGE:-${XDG_DATA_HOME:-$HOME/.local/share}/rustos-vm/home.img}
    python3 - "$RUSTOS_HOME_IMAGE" <<'PY'
import os, stat, sys
from pathlib import Path
p = Path(sys.argv[1])
size = 8 * 1024 * 1024
p.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
try:
    fd = os.open(p, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
except FileExistsError:
    st = p.lstat()
    if not stat.S_ISREG(st.st_mode) or st.st_size != size or st.st_nlink != 1:
        sys.exit(f"Invalid RustOS home disk {p}")
    with p.open("rb") as f:
        if f.read(8) != b"RUSTHOME":
            sys.exit(f"Wrong RustOS home disk signature in {p}")
else:
    with os.fdopen(fd,"wb") as f:
        f.write(b"RUSTHOME")
        f.truncate(size)
        f.flush()
        os.fsync(f.fileno())
PY
    RUSTOS_HOME_ARGS=(-drive "file=${RUSTOS_HOME_IMAGE//,/,,},format=raw,if=none,id=rusthome" -device virtio-blk-pci,drive=rusthome,disable-legacy=on)
fi
