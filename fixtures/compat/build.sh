#!/usr/bin/env bash
# Independently builds the ordinary Win64 GUI fixtures in fixtures/compat.
#
# Each EXE is a separate no-CRT PE32+ x86-64 Windows-subsystem (2) program
# importing user32.dll/gdi32.dll/kernel32.dll through normal import tables.
# Toolchain: rustc (stable) for x86_64-unknown-uefi as a COFF producer plus
# the rust-lld shipped in its sysroot; no network, no CRT, no mingw/clang.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

target="x86_64-unknown-uefi"
sysroot="$(rustc --print sysroot)"
host="$(rustc -vV | sed -n 's/^host: //p')"
rust_lld="$sysroot/lib/rustlib/$host/bin/rust-lld"
if [[ ! -x "$rust_lld" ]]; then
    command -v rust-lld >/dev/null 2>&1 || {
        echo "build.sh: rust-lld not found" >&2
        exit 1
    }
    rust_lld="$(command -v rust-lld)"
fi

tmp="$(mktemp -d "$script_dir/.build.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

for lib in kernel32 user32 gdi32; do
    "$rust_lld" -flavor link \
        /lib /nologo /machine:x64 \
        /def:"$lib.def" \
        /out:"$tmp/$lib.lib"
done

for app in gui_paint gui_events gui_timer; do
    rustc \
        --target "$target" \
        --edition=2021 \
        --crate-type=lib \
        --emit=obj \
        -C opt-level=s \
        -C panic=abort \
        -C codegen-units=1 \
        -C debuginfo=0 \
        -o "$tmp/$app.obj" \
        "src/$app.rs"
    "$rust_lld" -flavor link \
        /nologo \
        /machine:x64 \
        /subsystem:windows \
        /entry:entry \
        /nodefaultlib \
        /brepro \
        /out:"$app.exe" \
        "$tmp/$app.obj" \
        "$tmp/user32.lib" \
        "$tmp/gdi32.lib" \
        "$tmp/kernel32.lib"
    echo "built $script_dir/$app.exe"
done
