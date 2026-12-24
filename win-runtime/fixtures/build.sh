#!/usr/bin/env bash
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

link_lib() {
    local name="$1"
    "$rust_lld" -flavor link /lib /nologo /machine:x64 \
        "/def:$name.def" "/out:$tmp/$name.lib" >/dev/null
}
link_lib kernel32
link_lib ucrtbase
link_lib user32
link_lib advapi32
link_lib kernel32_ordinal

build_exe() {
    local name="$1" entry="$2" subsystem="$3"
    shift 3
    rustc --target "$target" --edition=2021 --crate-type=lib --emit=obj \
        -C opt-level=s -C panic=abort -C codegen-units=1 -C debuginfo=0 \
        -o "$tmp/$name.obj" "$name.rs"
    "$rust_lld" -flavor link /nologo /machine:x64 "/subsystem:$subsystem" \
        "/entry:$entry" /nodefaultlib /brepro "/out:$name.exe" \
        "$tmp/$name.obj" "$@"
}

build_exe winapi_suite rustos_winapi_suite_entry console \
    "$tmp/kernel32.lib" "$tmp/ucrtbase.lib"
build_exe window_gateway rustos_window_gateway_entry windows \
    "$tmp/kernel32.lib" "$tmp/user32.lib"
build_exe window_strict rustos_window_strict_entry windows \
    "$tmp/kernel32.lib" "$tmp/user32.lib"
build_exe missing_imports rustos_missing_imports_entry console \
    "$tmp/kernel32.lib" "$tmp/advapi32.lib"
build_exe ordinal rustos_ordinal_entry console \
    "$tmp/kernel32_ordinal.lib"

ls -l winapi_suite.exe window_gateway.exe window_strict.exe missing_imports.exe ordinal.exe
