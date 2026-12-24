# QEMU network arguments for RustOS. Source this file, then append
# "${RUSTOS_NET_ARGS[@]}" to the QEMU command.
#
# RUSTOS_NET_MODE:
#   nat    - default QEMU user-mode NAT on the host's current network.
#            No hostfwd/port forwarding and no host network reconfiguration.
#   bridge - explicitly join an already configured Linux bridge; requires
#            RUSTOS_NET_BRIDGE=<existing bridge interface>.
#   tap    - explicitly reuse an already created TAP interface; requires
#            RUSTOS_NET_TAP=<existing tap interface>. QEMU runs no ifup/down
#            scripts (`script=no,downscript=no`).
#   off    - no network device (`-net none`).
#
# This script is read-only with respect to host networking. It never calls ip,
# brctl, nmcli, sudo, qemu-bridge-helper setup scripts, or firewall tools.

RUSTOS_NET_ARGS=()
RUSTOS_NET_DESC=""

_rustos_net_fail() {
    echo "network.sh: $*" >&2
    return 1
}

_rustos_net_mode="${RUSTOS_NET_MODE:-nat}"
_rustos_net_sysfs="${RUSTOS_NET_SYSFS:-/sys/class/net}"

case "$_rustos_net_mode" in
    off|none)
        RUSTOS_NET_ARGS=(-net none)
        RUSTOS_NET_DESC="off"
        ;;
    nat|user)
        # slirp user networking: outbound traffic uses the host's current
        # network and resolver. Deliberately no hostfwd= options.
        RUSTOS_NET_ARGS=(
            -netdev "user,id=net0"
            -device "e1000,netdev=net0"
        )
        RUSTOS_NET_DESC="QEMU user-mode NAT (10.0.2.15/24, gateway 10.0.2.2, DNS 10.0.2.3)"
        ;;
    bridge)
        _rustos_bridge="${RUSTOS_NET_BRIDGE:-}"
        if [[ -z $_rustos_bridge ]]; then
            _rustos_net_fail "RUSTOS_NET_MODE=bridge requires RUSTOS_NET_BRIDGE=<existing bridge>"
            return 1
        fi
        if [[ ! $_rustos_bridge =~ ^[A-Za-z0-9_.:-]{1,15}$ ]]; then
            _rustos_net_fail "invalid bridge interface name: $_rustos_bridge"
            return 1
        fi
        if [[ ! -d "$_rustos_net_sysfs/$_rustos_bridge/bridge" ]]; then
            _rustos_net_fail "bridge '$_rustos_bridge' does not exist; create/configure it yourself first"
            return 1
        fi
        # QEMU's bridge backend attaches to the existing bridge via its normal
        # privileged helper; this script does not invoke or configure it.
        RUSTOS_NET_ARGS=(
            -netdev "bridge,id=net0,br=$_rustos_bridge"
            -device "e1000,netdev=net0"
        )
        RUSTOS_NET_DESC="QEMU bridge $_rustos_bridge (preconfigured)"
        ;;
    tap)
        _rustos_tap="${RUSTOS_NET_TAP:-}"
        if [[ -z $_rustos_tap ]]; then
            _rustos_net_fail "RUSTOS_NET_MODE=tap requires RUSTOS_NET_TAP=<existing tap interface>"
            return 1
        fi
        if [[ ! $_rustos_tap =~ ^[A-Za-z0-9_.:-]{1,15}$ ]]; then
            _rustos_net_fail "invalid tap interface name: $_rustos_tap"
            return 1
        fi
        # A Linux TAP has tun_flags; do not accept an arbitrary Ethernet port.
        if [[ ! -e "$_rustos_net_sysfs/$_rustos_tap/tun_flags" ]]; then
            _rustos_net_fail "tap '$_rustos_tap' does not exist; create/configure it yourself first"
            return 1
        fi
        RUSTOS_NET_ARGS=(
            -netdev "tap,id=net0,ifname=$_rustos_tap,script=no,downscript=no"
            -device "e1000,netdev=net0"
        )
        RUSTOS_NET_DESC="QEMU tap $_rustos_tap (preconfigured, no scripts)"
        ;;
    *)
        _rustos_net_fail "unknown RUSTOS_NET_MODE='$_rustos_net_mode' (expected nat, bridge, tap or off)"
        return 1
        ;;
esac

unset _rustos_net_mode _rustos_net_sysfs _rustos_bridge _rustos_tap
