#!/usr/bin/env bash
# Reproducible no-CRT build of fixtures/handles/handles.exe.
#
# Uses only the installed Rust toolchain (x86_64-unknown-uefi target + the
# rust-lld shipped in its sysroot). No CRT, no external downloads.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

target="x86_64-unknown-uefi"
sysroot="$(rustc --print sysroot)"
host="$(rustc -vV | sed -n 's/^host: //p')"
rust_lld="$sysroot/lib/rustlib/$host/bin/rust-lld"

if [[ ! -x "$rust_lld" ]]; then
    if command -v rust-lld >/dev/null 2>&1; then
        rust_lld="$(command -v rust-lld)"
    else
        echo "build.sh: rust-lld not found (sysroot: $sysroot)" >&2
        exit 1
    fi
fi

tmp="$(mktemp -d "$script_dir/.build.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

# 1. Compile no_std Rust into a COFF object (UEFI target uses the Win64 ABI).
rustc \
    --target "$target" \
    --edition=2021 \
    --crate-type=lib \
    --emit=obj \
    -C opt-level=s \
    -C panic=abort \
    -C codegen-units=1 \
    -C debuginfo=0 \
    -o "$tmp/handles.obj" \
    handles.rs

# 2. Build the import library with exactly the six allowed kernel32 names.
"$rust_lld" -flavor link \
    /lib \
    /nologo \
    /machine:x64 \
    /def:kernel32.def \
    /out:"$tmp/kernel32.lib"

# 3. Link a PE32+ console executable with no default libraries.
#    /brepro makes the PE timestamp a deterministic hash.
"$rust_lld" -flavor link \
    /nologo \
    /machine:x64 \
    /subsystem:console \
    /entry:rustos_handles_entry \
    /nodefaultlib \
    /brepro \
    /out:handles.exe \
    "$tmp/handles.obj" \
    "$tmp/kernel32.lib"

echo "built $script_dir/handles.exe"
