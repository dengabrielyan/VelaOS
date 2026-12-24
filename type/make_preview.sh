#!/bin/sh
# Render artifacts/cyrillic_preview.png through the real Rust blitter.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
raw="${TMPDIR:-/tmp}/rustos-type-cyrillic-preview.$$.rgba"
trap 'rm -f "$raw"' EXIT INT TERM

cd "$here"
cargo run --quiet --release --example cyrillic_preview -- "$raw"
python3 tools/raw_to_png.py "$raw" 1024 768 artifacts/cyrillic_preview.png
