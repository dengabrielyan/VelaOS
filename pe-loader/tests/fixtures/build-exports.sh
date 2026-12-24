#!/usr/bin/env bash
# Reproducible build of pe-loader/tests/fixtures/exports.exe.
set -euo pipefail

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

target="x86_64-unknown-uefi"
sysroot="$(rustc --print sysroot)"
host="$(rustc -vV | sed -n 's/^host: //p')"
rust_lld="$sysroot/lib/rustlib/$host/bin/rust-lld"
if [[ ! -x "$rust_lld" ]]; then
    rust_lld="$(command -v rust-lld)"
fi

tmp="$(mktemp -d "$here/.build.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

rustc \
    --target "$target" \
    --edition=2021 \
    --crate-type=lib \
    --emit=obj \
    -C opt-level=s \
    -C panic=abort \
    -C codegen-units=1 \
    -C debuginfo=0 \
    -o "$tmp/exports.obj" \
    exports.rs

"$rust_lld" -flavor link \
    /nologo /machine:x64 /subsystem:console \
    /entry:rustos_exports_entry /nodefaultlib /brepro \
    /def:exports.def \
    /implib:"$tmp/exports.lib" \
    /out:exports.exe \
    "$tmp/exports.obj"

echo "built $here/exports.exe ($(stat -c %s exports.exe) bytes)"
