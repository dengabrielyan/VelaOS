#!/usr/bin/env bash
# test.sh - automated QEMU+OVMF regression checks for boot-next.
#
# Runs the menu over a vvfat ESP (default/1/Enter -> placeholder kernel,
# 2 -> M0 demo, 3 -> reboot, 4 -> shutdown, missing-kernel fallback) and
# boots the packaged dist/rustos-kernel.img as a hard disk.
set -uo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
cd "$here"

pass=0
fail=0
log=$(mktemp)

check() {
    local name=$1
    shift
    if "$@"; then
        echo "PASS $name"
        pass=$((pass + 1))
    else
        echo "FAIL $name"
        fail=$((fail + 1))
    fi
}

contains() { grep -qa "$1" "$2"; }

cargo build --release || exit 1

TIMEOUT=15 ./run.sh --no-build >"$log" 2>&1
check "default [1] boots placeholder kernel" contains "HELLO FROM RUST UEFI" "$log"

TIMEOUT=15 BOOTMENU_INPUT=1 ./run.sh --no-build >"$log" 2>&1
check "key 1 boots placeholder kernel" contains "HELLO FROM RUST UEFI" "$log"

TIMEOUT=15 BOOTMENU_INPUT=$'\r' ./run.sh --no-build >"$log" 2>&1
check "Enter boots placeholder kernel" contains "HELLO FROM RUST UEFI" "$log"

BOOTMENU_INPUT=2 ./run.sh --no-build >"$log" 2>&1
rc=$?
check "[2] boots M0 demo (QEMU exit $rc)" \
    contains "Hello from a real PE32+ .exe running on bare metal" "$log"
check "[2] powers QEMU off cleanly" test "$rc" -eq 0

BOOTMENU_INPUT=3 ./run.sh --no-build >"$log" 2>&1
check "[3] reboot exits QEMU 0" test $? -eq 0

BOOTMENU_INPUT=4 ./run.sh --no-build >"$log" 2>&1
check "[4] shutdown exits QEMU 0" test $? -eq 0

# Missing kernel -> clear error + M0 fallback.
TIMEOUT=15 ./run.sh --no-build >/dev/null 2>&1   # make sure esp/ exists
mv esp/EFI/RustOS/kernel.efi "$log.kernel"
timeout 20 qemu-system-x86_64 -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive format=raw,file=fat:rw:esp,if=ide,index=0 \
    -net none -serial stdio -display none -no-reboot >"$log" 2>&1
rc=$?
mv "$log.kernel" esp/EFI/RustOS/kernel.efi
check "missing kernel reports an error" \
    contains "ERROR: cannot boot RustOS kernel" "$log"
check "missing kernel falls back to M0" \
    contains "Hello from a real PE32+ .exe running on bare metal" "$log"
check "fallback powers QEMU off cleanly" test "$rc" -eq 0

# Packaged raw image as a hard disk (snapshot: checksum stays intact).
placeholder="$here/../../../work/proto/uefi-hello/target/x86_64-unknown-uefi/release/uefi-hello.efi"

./make-kernel-image.sh --no-build --kernel "$placeholder" >"$log" 2>&1
check "make-kernel-image.sh creates the image" test -f dist/rustos-kernel.img

timeout 25 qemu-system-x86_64 -machine q35 -m 256M \
    -bios /usr/share/ovmf/OVMF.fd \
    -drive file=dist/rustos-kernel.img,format=raw,if=ide,index=0,snapshot=on \
    -net none -serial stdio -display none -no-reboot >"$log" 2>&1
check "raw image boots placeholder kernel" contains "HELLO FROM RUST UEFI" "$log"

# The real kernel, when it exists, is picked up automatically.
real_kernel="$here/../kernel/target/x86_64-unknown-uefi/release/rustos-kernel.efi"
if [ -f "$real_kernel" ]; then
    ./make-kernel-image.sh --no-build >"$log" 2>&1
    timeout 25 qemu-system-x86_64 -machine q35 -m 256M \
        -bios /usr/share/ovmf/OVMF.fd \
        -drive file=dist/rustos-kernel.img,format=raw,if=ide,index=0,snapshot=on \
        -net none -serial stdio -display none -no-reboot >"$log" 2>&1
    rc=$?
    check "raw image starts the real kernel" contains "RustOS kernel v0.1.0" "$log"
    # The kernel itself is owned by another agent and is still in flux, so its
    # selftest result is reported but does not fail this boot-chain test.
    if contains "KERNEL SELFTEST OK" "$log" && [ "$rc" -eq 0 ]; then
        echo "NOTE real kernel selftest completed and powered QEMU off"
    else
        echo "NOTE real kernel selftest did not complete (QEMU exit $rc; kernel-owned, in progress)"
    fi
else
    echo "SKIP real kernel not built at $real_kernel"
    ./make-kernel-image.sh --no-build --kernel "$placeholder" >"$log" 2>&1
fi

rm -f "$log"
echo
echo "$pass passed, $fail failed"
[ "$fail" -eq 0 ]
