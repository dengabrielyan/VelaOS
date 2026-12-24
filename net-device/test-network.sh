#!/usr/bin/env bash
# Host-side contract checks for vm/network.sh; never creates/changes host NICs.
set -euo pipefail
cd "$(dirname "$0")/.."

fail() { echo "FAIL: $*" >&2; exit 1; }
assert_args() {
    local expected="$1"
    local actual="${RUSTOS_NET_ARGS[*]}"
    [[ $actual == "$expected" ]] || fail "args: expected '$expected', got '$actual'"
}

unset RUSTOS_NET_MODE RUSTOS_NET_BRIDGE RUSTOS_NET_TAP RUSTOS_NET_SYSFS RUSTOS_NET_ARGS RUSTOS_NET_DESC || true
source vm/network.sh
assert_args "-netdev user,id=net0 -device e1000,netdev=net0"
[[ $RUSTOS_NET_DESC == *"user-mode NAT"* ]] || fail "default NAT description"
[[ " ${RUSTOS_NET_ARGS[*]} " != *"hostfwd"* ]] || fail "NAT must not forward ports"

RUSTOS_NET_MODE=off
source vm/network.sh
assert_args "-net none"

RUSTOS_NET_MODE=nat
source vm/network.sh
assert_args "-netdev user,id=net0 -device e1000,netdev=net0"

if ( RUSTOS_NET_MODE=bridge source vm/network.sh ) >/dev/null 2>&1; then
    fail "bridge without name must fail"
fi
if ( RUSTOS_NET_MODE=tap source vm/network.sh ) >/dev/null 2>&1; then
    fail "tap without name must fail"
fi
if ( RUSTOS_NET_MODE=bogus source vm/network.sh ) >/dev/null 2>&1; then
    fail "unknown mode must fail"
fi
if ( RUSTOS_NET_MODE=bridge RUSTOS_NET_BRIDGE='bad/name' source vm/network.sh ) >/dev/null 2>&1; then
    fail "invalid bridge name must fail"
fi

tmp=$(mktemp -d /tmp/rustos-net-script.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/br0/bridge" "$tmp/tap0"
: > "$tmp/tap0/tun_flags"

RUSTOS_NET_MODE=bridge RUSTOS_NET_BRIDGE=br0 RUSTOS_NET_SYSFS="$tmp"
source vm/network.sh
assert_args "-netdev bridge,id=net0,br=br0 -device e1000,netdev=net0"

RUSTOS_NET_MODE=tap RUSTOS_NET_TAP=tap0 RUSTOS_NET_SYSFS="$tmp"
source vm/network.sh
assert_args "-netdev tap,id=net0,ifname=tap0,script=no,downscript=no -device e1000,netdev=net0"

if ( RUSTOS_NET_MODE=tap RUSTOS_NET_TAP=br0 RUSTOS_NET_SYSFS="$tmp" source vm/network.sh ) >/dev/null 2>&1; then
    fail "non-tap interface must be rejected"
fi

echo "network.sh tests: OK"
