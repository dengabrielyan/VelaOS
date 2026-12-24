#!/usr/bin/env bash
# Static contract checks for fixtures/win64/native.exe.
# Uses only binutils (objdump), coreutils and bash; no execution of the PE.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd "$script_dir"

exe="native.exe"
if [[ ! -f "$exe" ]]; then
    echo "verify.sh: $exe is missing; run ./build.sh first" >&2
    exit 1
fi

pass() { echo "PASS: $*"; }
fail() { echo "verify.sh: FAIL: $*" >&2; exit 1; }

tmp="$(mktemp -d "$script_dir/.verify.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT

# --- file size and format ---------------------------------------------------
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
objdump -s -j .data "$exe" > "$tmp/data.txt"
objdump -s -j .rdata "$exe" > "$tmp/rdata.txt"

# --- optional header --------------------------------------------------------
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
(( 16#$entry_hex > 0 )) || fail "AddressOfEntryPoint is zero"
pass "AddressOfEntryPoint = 0x$entry_hex"

# --- imports: exactly one DLL, exactly five named kernel32 functions ---------
mapfile -t dlls < <(awk '/DLL Name: / { print $3 }' "$tmp/headers.txt")
(( ${#dlls[@]} == 1 )) || fail "expected 1 imported DLL, got ${#dlls[@]}"
[[ "${dlls[0]}" == "kernel32.dll" ]] \
    || fail "imported DLL is '${dlls[0]}', expected 'kernel32.dll'"
pass "only imported DLL is kernel32.dll"

mapfile -t imports < <(awk '$2 == "<none>" { print $4 }' "$tmp/headers.txt")
expected=(ExitProcess GetLastError GetStdHandle SetLastError WriteConsoleW)
imports_sorted="$(printf '%s\n' "${imports[@]}" | LC_ALL=C sort)"
expected_sorted="$(printf '%s\n' "${expected[@]}" | LC_ALL=C sort)"
[[ "$imports_sorted" == "$expected_sorted" ]] \
    || fail "import set mismatch; got: $imports_sorted"
(( ${#imports[@]} == 5 )) || fail "expected 5 imports, got ${#imports[@]}"
if grep -q '<ordinal>' "$tmp/headers.txt"; then
    fail "ordinal import found"
fi
pass "imports exactly: ${expected[*]} (5 named imports, no ordinals)"

# --- writable .data global and UTF-16 message -------------------------------
data_size_hex="$(awk '$2 == ".data" { print $3; exit }' "$tmp/sections.txt")"
[[ "$data_size_hex" == "00000004" ]] \
    || fail ".data size is 0x$data_size_hex, expected 4 bytes for the output DWORD"
data_flags="$(awk '$2 == ".data" { getline; print; exit }' "$tmp/sections.txt")"
[[ "$data_flags" != *"READONLY"* ]] || fail ".data section is marked read-only"
grep -q 'e00ddcba' "$tmp/data.txt" \
    || fail ".data does not hold the 0xBADC0DE0 sentinel"
pass ".data is writable and holds the 4-byte mutable g_chars_written sentinel 0xBADC0DE0"

data_va="0x$(awk '$2 == ".data" { va = $4; sub(/^0+/, "", va); print va; exit }' "$tmp/sections.txt")"
grep -Eq "lea[[:space:]].*%r9.*# ${data_va}\$" "$tmp/disasm.txt" \
    || fail "WriteConsoleW 4th argument (R9) is not &g_chars_written at $data_va"
grep -Eq "mov[[:space:]].*%eax.*# ${data_va}\$" "$tmp/disasm.txt" \
    || fail "post-call read is not from g_chars_written at $data_va"
pass "WriteConsoleW receives &g_chars_written ($data_va) in R9 and reads it back"

grep -q '57006900 6e003600 34002000 6e006100' "$tmp/rdata.txt" \
    && grep -q '74006900 76006500 20004f00 4b000d00' "$tmp/rdata.txt" \
    && grep -q '0a000000' "$tmp/rdata.txt" \
    || fail "UTF-16LE 'Win64 native OK\\r\\n' bytes not found in .rdata"
pass ".rdata contains UTF-16LE 'Win64 native OK\\r\\n' (17 code units)"

# --- no direct syscalls -----------------------------------------------------
if grep -Eiq '\b(syscall|sysenter|sysret|sysexit)\b|int[[:space:]]+\$0x(80|2e)' "$tmp/disasm.txt"; then
    fail "direct syscall instruction found in disassembly"
fi
pass "no direct syscall/sysenter/int 0x80/int 0x2e instructions"

# --- entry returns 42 with a normal ret -------------------------------------
awk '
    /mov[[:space:]]+\$0x2a,%eax/ { seen_mov = 1; next }
    seen_mov && /add[[:space:]]+\$0x28,%rsp/ { seen_add = 1; next }
    seen_add && /ret([[:space:]]|$)/ { seen_ret = 1; exit }
    END { exit !(seen_mov && seen_add && seen_ret) }
' "$tmp/disasm.txt" \
    || fail "entry success path is not 'mov eax, 42; add rsp, 0x28; ret'"
pass "entry success path ends with 'mov eax, 42; add rsp, 0x28; ret'"

# --- failures call ExitProcess(1) -------------------------------------------
if ! grep -q 'mov[[:space:]]*\$0x1,%ecx' "$tmp/disasm.txt"; then
    fail "ExitProcess(1) argument setup not found"
fi
pass "failure handler sets ECX = 1 for ExitProcess"

echo
echo "ALL STATIC CHECKS PASSED"
sha256sum "$exe"
