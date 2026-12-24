#!/usr/bin/env bash
# Enforce the VelaOS public-release rule:
# GitHub receives only clean source, tests, documentation and build tooling.
set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
ALLOW_DIRTY=0
for arg in "$@"; do
    case "$arg" in
        --allow-dirty) ALLOW_DIRTY=1 ;;
        -h|--help)
            sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            printf 'check-public-release: unknown argument: %s\n' "$arg" >&2
            exit 2
            ;;
    esac
done

cd -- "$ROOT"

if (( ALLOW_DIRTY == 0 )); then
    dirty="$(git status --porcelain=v1 --untracked-files=all)"
    if [[ -n "$dirty" ]]; then
        printf '%s\n' "$dirty" >&2
        printf 'check-public-release: REFUSED: working tree is not clean. Commit or ignore local files before push.\n' >&2
        exit 1
    fi
fi

git diff --check >/dev/null

python3 - "$ROOT" <<'PY'
import os
import re
import subprocess
import sys
from pathlib import Path

root = Path(sys.argv[1])

def git(*args):
    return subprocess.check_output(["git", *args], cwd=root)

files = [p for p in git("ls-files", "-z").decode("utf-8", "replace").split("\0") if p]
if not files:
    raise SystemExit("check-public-release: ERROR: no tracked files")

required = [
    "LICENSE",
    "CONTRIBUTING.md",
    "README.md",
    ".gitignore",
    ".githooks/pre-push",
    "tools/rebuild-rustos.sh",
    "tools/make-image.py",
    "tools/check-rustos-artifacts.sh",
    "tools/check-public-release.sh",
]
missing = [p for p in required if not (root / p).is_file()]
if missing:
    raise SystemExit("check-public-release: ERROR: missing required public files: " + ", ".join(missing))

forbidden_paths = [
    re.compile(r"^(mvp-qa|desktop-qa|stage1-qa|stage2-qa|docs/os-spec|\.wave-mvp|work|"
               r"kernel|kernel-v2|kernel-mt|kernel-pe|kexec|mm|mouse|uefi-hal|usermode|"
               r"pe-user|win32-shim|boot-menu|ui-lab)(/|$)"),
    re.compile(r"(^|/)(target|dist|artifacts|__pycache__)(/|$)"),
    re.compile(r"\.(img|efi|iso|ppm|qcow2?|log|pdb|rlib|rmeta|o|obj|pyc)$", re.I),
    re.compile(r"(^|/)ChromeSetup\.exe$", re.I),
    re.compile(r"(^|/)(\.env(\.|$)|id_rsa|id_ed25519|.*\.pem$|.*\.key$|.*\.p12$|.*\.pfx$)", re.I),
    re.compile(r"^(tools/(install-to-disk\.sh|stage-external\.sh|make-image\.sh|mkdisk\.py)|"
               r"vm/rustos-domain\.xml|vm/rustos-vm\.desktop|vm/share/exchange_e2e\.py)$"),
    re.compile(r"(^|/)(qemu_.*\.py|drive_qemu\.py|.*_test\.py|gui_test\.py|tablet_test\.py|"
               r"workspace_test\.py|kernel_smoke\.py)$"),
]
bad_paths = []
for name in files:
    if any(rx.search(name) for rx in forbidden_paths):
        bad_paths.append(name)
if bad_paths:
    print("check-public-release: forbidden files tracked in Git:", file=sys.stderr)
    for name in bad_paths[:80]:
        print("  " + name, file=sys.stderr)
    if len(bad_paths) > 80:
        print(f"  ... and {len(bad_paths) - 80} more", file=sys.stderr)
    raise SystemExit(1)

secret_patterns = [
    re.compile(r"/home/aggregate\b"),
    re.compile(r"/run/media/aggregate\b"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}\b"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"),
]
hits = []
total = 0
oversize = []
MAX_FILE = 8 * 1024 * 1024
for name in files:
    path = root / name
    if not path.is_file():
        continue
    size = path.stat().st_size
    total += size
    if size > MAX_FILE:
        oversize.append((name, size))
    try:
        text = path.read_text(encoding="utf-8")
    except (UnicodeDecodeError, OSError):
        continue
    for lineno, line in enumerate(text.splitlines(), 1):
        if name == "tools/check-public-release.sh":
            continue
        for rx in secret_patterns:
            if rx.search(line):
                hits.append((name, lineno, rx.pattern))
                break

if oversize:
    print("check-public-release: tracked files exceed the 8 MiB public limit:", file=sys.stderr)
    for name, size in oversize:
        print(f"  {name} ({size} bytes)", file=sys.stderr)
    raise SystemExit(1)

if hits:
    print("check-public-release: potential private data or secrets found:", file=sys.stderr)
    for name, lineno, pat in hits[:80]:
        print(f"  {name}:{lineno}: {pat}", file=sys.stderr)
    raise SystemExit(1)

print(f"OK: public release tree is clean ({len(files)} files, {total / (1024 * 1024):.2f} MiB)")
PY
