#!/usr/bin/env bash
# Reproducible build of pe-loader/tests/fixtures/large.exe (>64 KiB real PE32+).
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
    -o "$tmp/large.obj" \
    large.rs

"$rust_lld" -flavor link \
    /lib /nologo /machine:x64 \
    /def:kernel32.def \
    /out:"$tmp/kernel32.lib"

"$rust_lld" -flavor link \
    /nologo /machine:x64 \
    /subsystem:console \
    /entry:rustos_large_entry \
    /nodefaultlib \
    /brepro \
/dynamicbase \
    /out:large.exe \
    "$tmp/large.obj" \
    "$tmp/kernel32.lib"

echo "built $here/large.exe ($(stat -c %s large.exe) bytes)"
