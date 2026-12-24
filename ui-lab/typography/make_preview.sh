#!/bin/sh
# Regenerate atlases + Rust tables, build nothing in-tree, then render the
# contact sheet through the real Rust blitter and convert it to PNG.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
tmp="${TMPDIR:-/tmp}/rustos-typography-preview.$$.rgba"
target="${CARGO_TARGET_DIR:-${TMPDIR:-/tmp}/rustos-type-target}"
trap 'rm -f "$tmp"' EXIT INT TERM

cd "$here"
python3 gen_fonts.py
CARGO_TARGET_DIR="$target" cargo run --quiet --release \
    --manifest-path rustos-type/Cargo.toml --example preview -- "$tmp"
python3 png_from_raw.py "$tmp" 1024 768 preview.png
magick identify preview.png
