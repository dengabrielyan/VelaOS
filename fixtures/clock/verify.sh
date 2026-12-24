#!/usr/bin/env bash
# Static contract checks for fixtures/clock/clock.exe.
# Uses only binutils (objdump), coreutils and bash; does not execute the PE.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

exe="clock.exe"
if [[ ! -f "$exe" ]]; then
    echo "verify.sh: $exe is missing; run ./build.sh first" >&2
    exit 1
fi

pass() { echo "PASS: $*"; }
fail() { echo "verify.sh: FAIL: $*" >&2; exit 1; }

tmp="$(mktemp -d "$script_dir/.verify.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

size="$(stat -c %s "$exe")"
(( size <= 65536 )) || fail "file size $size exceeds 65536 bytes"
pass "file size = $size bytes (<= 65536)"

file_info="$(file -b "$exe")"
[[ "$file_info" == *"PE32+ executable"*"console"*"x86-64"* ]] \
    || fail "unexpected file type: $file_info"
pass "file type: $file_info"

objdump -p "$exe" > "$tmp/headers.txt"
objdump -h "$exe" > "$tmp/sections.txt"
objdump -d "$exe" > "$tmp/disasm.txt"
objdump -s -j .rdata "$exe" > "$tmp/rdata.txt"

grep -q 'Magic[[:space:]]*020b[[:space:]]*(PE32+)' "$tmp/headers.txt" \
    || fail "optional header magic is not 020b (PE32+)"
pass "PE32+ optional header (magic 020b)"

grep -q 'Subsystem[[:space:]]*00000003[[:space:]]*(Windows CUI)' "$tmp/headers.txt" \
    || fail "subsystem is not 3 (Windows CUI)"
pass "subsystem 3 (console)"

size_of_image_hex="$(awk '$1 == "SizeOfImage" { print $2; exit }' "$tmp/headers.txt")"
size_of_image=$((16#$size_of_image_hex))
(( size_of_image > 0 && size_of_image <= 65536 )) \
    || fail "SizeOfImage 0x$size_of_image_hex ($size_of_image) exceeds 65536 bytes"
pass "SizeOfImage = 0x$size_of_image_hex ($size_of_image bytes, <= 65536)"

entry_hex="$(awk '$1 == "AddressOfEntryPoint" { print $2; exit }' "$tmp/headers.txt")"
image_base_hex="$(awk '$1 == "ImageBase" { print $2; exit }' "$tmp/headers.txt")"
(( 16#$entry_hex > 0 )) || fail "AddressOfEntryPoint is zero"
entry_va="$(printf '%x' $((16#$image_base_hex + 16#$entry_hex)))"
pass "AddressOfEntryPoint = 0x$entry_hex (VA 0x$entry_va)"

# --- imports: only kernel32.dll, exactly the eight allowed named APIs ---------
mapfile -t dlls < <(awk '/DLL Name: / { print $3 }' "$tmp/headers.txt")
(( ${#dlls[@]} == 1 )) || fail "expected 1 imported DLL, got ${#dlls[@]}"
[[ "${dlls[0]}" == "kernel32.dll" ]] \
    || fail "imported DLL is '${dlls[0]}', expected 'kernel32.dll'"
pass "only imported DLL is kernel32.dll"

mapfile -t imports < <(awk '$2 == "<none>" { print $4 }' "$tmp/headers.txt")
expected=(
    ExitProcess
    GetLastError
    GetStdHandle
    GetTickCount
    GetTickCount64
    QueryPerformanceCounter
    QueryPerformanceFrequency
    WriteFile
)
imports_sorted="$(printf '%s\n' "${imports[@]}" | LC_ALL=C sort)"
expected_sorted="$(printf '%s\n' "${expected[@]}" | LC_ALL=C sort)"
[[ "$imports_sorted" == "$expected_sorted" ]] \
    || fail "import set mismatch; got: $imports_sorted"
(( ${#imports[@]} == 8 )) || fail "expected 8 imports, got ${#imports[@]}"
if grep -q '<ordinal>' "$tmp/headers.txt"; then
    fail "ordinal import found"
fi
pass "imports exactly: ${expected[*]} (8 named imports, no ordinals)"

# --- strings / format --------------------------------------------------------
grep -q '436c6f63 6b204f4b 0d0a' "$tmp/rdata.txt" \
    || fail ".rdata does not contain 'Clock OK\\r\\n'"
pass ".rdata contains 'Clock OK\\r\\n'"

# "Uptime ms: " is emitted by the formatter as immediates in .text.
grep -qi '6d20656d69747055' "$tmp/disasm.txt" \
    || fail "formatter immediate for \"Uptime m\" not found"
grep -qi 'movw[[:space:]]*\$0x3a73' "$tmp/disasm.txt" \
    || fail "formatter immediate for \"s:\" not found"
grep -qi 'movb[[:space:]]*\$0x20,0x32(%rsp)' "$tmp/disasm.txt" \
    || fail "formatter immediate for the trailing space not found"
pass "formatter immediates encode prefix 'Uptime ms: '"

# --- no direct syscalls ------------------------------------------------------
if grep -Eiq '\b(syscall|sysenter|sysret|sysexit)\b|int[[:space:]]+\$0x(80|2e)' "$tmp/disasm.txt"; then
    fail "direct syscall instruction found in disassembly"
fi
pass "no direct syscall/sysenter/int 0x80/int 0x2e instructions"

# --- entry returns 0 with a normal ret --------------------------------------
awk -v a="${entry_va}:" '
    !inside && index($0, a) { inside = 1 }
    inside { print; if ($0 ~ /ret([[:space:]]|$)/) exit }
' "$tmp/disasm.txt" > "$tmp/entry.txt"
[[ -s "$tmp/entry.txt" ]] || fail "entry disassembly not found"
head -n 1 "$tmp/entry.txt" | grep -q "$entry_va:" \
    || fail "entry disassembly does not start at 0x$entry_va"
grep -Eq 'xor[[:space:]]+%eax,%eax|mov[[:space:]]+\$0x0,%eax' "$tmp/entry.txt" \
    || fail "entry success path does not set EAX = 0"
tail -n 1 "$tmp/entry.txt" | grep -Eq 'ret([[:space:]]|$)' \
    || fail "entry success path does not end in ret"
pass "entry returns 0 via normal ret"

# Failure paths call ExitProcess with explicit nonzero codes.
grep -q '0x186a0' "$tmp/disasm.txt" || fail "poll limit constant not found"
grep -q 'ud2' "$tmp/disasm.txt" || fail "noreturn/ud2 fallback not found"
for code in 1 2 3 6 7 8 9 10 11 12 13 14; do
    hex="$(printf '%x' "$code")"
    grep -Eq "mov[[:space:]]+\\\$0x${hex},%ecx" "$tmp/disasm.txt" \
        || fail "failure exit code $code not found in disassembly"
done
# WriteFile stages 4 and 5 are passed to write_all in R9D and folded into
# the final ExitProcess code by fail_api().
for code in 4 5; do
    hex="$(printf '%x' "$code")"
    grep -Eq "mov[[:space:]]+\\\$0x${hex},%r9d" "$tmp/disasm.txt" \
        || fail "WriteFile failure stage $code not found in disassembly"
done
pass "all nonzero failure exit codes/stages are present in ExitProcess paths"

echo
echo "ALL STATIC CHECKS PASSED"
sha256sum "$exe"
