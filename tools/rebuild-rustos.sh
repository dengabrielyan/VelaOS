#!/usr/bin/env bash
# Canonical RustOS build / test / pack / smoke pipeline.
#
# Usage:
#   ./tools/rebuild-rustos.sh --quick   build UEFI EFI, repack stage2-qa/dist,
#                                      verify hashes and embedded ESP kernel
#   ./tools/rebuild-rustos.sh --tests   run sequential host tests
#   ./tools/rebuild-rustos.sh --qemu    one headless SMP QEMU smoke on dist
#   ./tools/rebuild-rustos.sh --full    tests + build/pack + QEMU smoke
#
# Options:
#   --smp N            QEMU vCPU count (default: 2)
#   --net MODE         none (default) or e1000 for QEMU user NAT
#   --timeout SECONDS  QEMU watchdog (default: 25)
#   --accel ACCEL      QEMU accelerator (default: kvm; use tcg without KVM)
#   --skip-tests       with --full: skip the host test phase
#   --help
#
# Resource policy (enforced before heavy work):
#   * no other cargo/rustc/rustdoc processes, no running RustOS QEMU;
#   * MemAvailable >= 2 GiB;
#   * CARGO_BUILD_JOBS=2 and nice -n 10 for every compiler/test command;
#   * only one short headless QEMU with snapshot=on, unique serial log and
#     an explicit watchdog; cleanup always runs through a trap.

set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd -P)"

DO_TESTS=0
DO_BUILD=0
DO_QEMU=0
DO_SKIP_TESTS=0
ANY_MODE=0
SMP="${RUSTOS_SMP:-2}"
QEMU_NET="${RUSTOS_QEMU_NET:-none}"
QEMU_TIMEOUT="${RUSTOS_QEMU_TIMEOUT:-25}"
QEMU_ACCEL="${RUSTOS_ACCEL:-kvm}"
OVMF="${OVMF:-/usr/share/ovmf/OVMF.fd}"
QEMU="${QEMU:-qemu-system-x86_64}"

usage() {
    sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'
}

log() {
    printf '[rebuild-rustos] %s\n' "$*"
}

warn() {
    printf '[rebuild-rustos] WARNING: %s\n' "$*" >&2
}

die() {
    printf '[rebuild-rustos] ERROR: %s\n' "$*" >&2
    exit 1
}

while (($# > 0)); do
    case "$1" in
        --quick)
            ANY_MODE=1; DO_BUILD=1; shift ;;
        --tests|--test)
            ANY_MODE=1; DO_TESTS=1; shift ;;
        --qemu)
            ANY_MODE=1; DO_QEMU=1; shift ;;
        --full|--all)
            ANY_MODE=1; DO_TESTS=1; DO_BUILD=1; DO_QEMU=1; shift ;;
        --skip-tests)
            DO_SKIP_TESTS=1; shift ;;
        --smp)
            [[ $# -ge 2 ]] || die "--smp needs a number"
            SMP="$2"; shift 2 ;;
        --smp=*)
            SMP="${1#*=}"; shift ;;
        --net)
            [[ $# -ge 2 ]] || die "--net needs none or e1000"
            QEMU_NET="$2"; shift 2 ;;
        --net=*)
            QEMU_NET="${1#*=}"; shift ;;
        --timeout)
            [[ $# -ge 2 ]] || die "--timeout needs seconds"
            QEMU_TIMEOUT="$2"; shift 2 ;;
        --timeout=*)
            QEMU_TIMEOUT="${1#*=}"; shift ;;
        --accel)
            [[ $# -ge 2 ]] || die "--accel needs kvm or tcg"
            QEMU_ACCEL="$2"; shift 2 ;;
        --accel=*)
            QEMU_ACCEL="${1#*=}"; shift ;;
        --ovmf)
            [[ $# -ge 2 ]] || die "--ovmf needs a path"
            OVMF="$2"; shift 2 ;;
        --qemu-bin)
            [[ $# -ge 2 ]] || die "--qemu-bin needs a path"
            QEMU="$2"; shift 2 ;;
        -h|--help)
            usage; exit 0 ;;
        *)
            die "unknown argument: $1 (try --help)" ;;
    esac
done

if (( DO_SKIP_TESTS != 0 )); then
    if (( DO_BUILD == 0 && DO_QEMU == 0 )); then
        die "--skip-tests only makes sense with --full or a mixed mode"
    fi
    DO_TESTS=0
fi
if (( ANY_MODE == 0 )); then
    DO_BUILD=1
fi

[[ "$SMP" =~ ^[0-9]+$ ]] || die "invalid --smp: $SMP"
(( SMP >= 1 && SMP <= 64 )) || die "--smp must be in 1..64"
[[ "$QEMU_TIMEOUT" =~ ^[0-9]+$ ]] || die "invalid --timeout: $QEMU_TIMEOUT"
(( QEMU_TIMEOUT >= 5 )) || die "--timeout must be at least 5 seconds"
[[ "$QEMU_ACCEL" =~ ^[a-zA-Z0-9_-]+$ ]] || die "invalid --accel: $QEMU_ACCEL"
case "$QEMU_NET" in
    none|off|nat|e1000) ;;
    *) die "--net must be none or e1000" ;;
esac
if [[ "$QEMU_NET" == "nat" ]]; then
    QEMU_NET=e1000
fi
if [[ "$QEMU_NET" == "off" ]]; then
    QEMU_NET=none
fi

BUILD_EFI="$ROOT/kernel-v3/build/kernel-v3-gui.efi"
TARGET_EFI="$ROOT/kernel-v3/target/x86_64-unknown-uefi/release/rustos-kernel-v3.efi"
DIST_DIR="$ROOT/stage2-qa/dist"
DIST_IMAGE="$DIST_DIR/rustos-stage2.img"
ARTIFACT_DIR="$ROOT/artifacts/rebuild-rustos"
MIN_MEM_KIB=$((2 * 1024 * 1024))

mem_available_kib() {
    if [[ -r /proc/meminfo ]]; then
        awk '/^MemAvailable:/ { print $2; exit }' /proc/meminfo
    else
        printf '0\n'
    fi
}

rustos_qemu_pids() {
    ps -eo pid=,comm=,args= 2>/dev/null \
        | awk '$2 ~ /^qemu-system/ && tolower($0) ~ /(rustos|stage2-qa\/dist\/rustos|mvp-qa)/ { print $1 }'
}

compiler_pids() {
    ps -eo pid=,comm=,args= 2>/dev/null \
        | awk '$2 ~ /^(cargo|rustc|rustdoc|rust-lld|clippy-driver|rust-analyzer)$/ { print $1 }'
}

check_resources() {
    local phase="$1"
    local mem
    mem="$(mem_available_kib)"
    if (( mem > 0 && mem < MIN_MEM_KIB )); then
        die "${phase}: MemAvailable=${mem} KiB is below $((MIN_MEM_KIB / 1024)) MiB; close memory-heavy work and retry"
    fi

    local compilers
    compilers="$(compiler_pids || true)"
    if [[ -n "$compilers" ]]; then
        printf '[rebuild-rustos] active compiler process(es):\n%s\n' "$(ps -o pid=,comm=,args= -p $compilers 2>/dev/null || true)" >&2
        die "${phase}: another cargo/rustc/rustdoc process is running; wait for it to finish"
    fi

    local qemus
    qemus="$(rustos_qemu_pids || true)"
    if [[ -n "$qemus" ]]; then
        printf '[rebuild-rustos] running RustOS QEMU process(es):\n%s\n' "$(ps -o pid=,etime=,args= -p $qemus 2>/dev/null || true)" >&2
        die "${phase}: close the running RustOS VM first (the pipeline allows one QEMU and repacks dist)"
    fi

    if ! command -v nice >/dev/null 2>&1; then
        die "${phase}: nice is required by the resource policy"
    fi
    command -v cargo >/dev/null 2>&1 || die "${phase}: cargo not found"
    command -v python3 >/dev/null 2>&1 || die "${phase}: python3 not found"
}

run_cargo_test() {
    local label="$1"
    local crate="$2"
    shift 2
    if [[ ! -f "$ROOT/$crate/Cargo.toml" ]]; then
        warn "skip test ${label}: ${crate}/Cargo.toml does not exist"
        return 0
    fi
    log "TEST ${label}"
    (
        cd -- "$ROOT/$crate"
        nice -n 10 env CARGO_BUILD_JOBS=2 cargo test --offline "$@"
    ) || die "test failed: ${label}"
    log "PASS ${label}"
}

run_tests() {
    check_resources "tests"
    command -v cargo >/dev/null 2>&1 || die "tests: cargo not found"

    run_cargo_test "cpu" "cpu"
    run_cargo_test "kernel-v3 paging" "kernel-v3" --test paging
    run_cargo_test "kernel-v3 smp" "kernel-v3" --test smp
    run_cargo_test "kernel-v3 lib" "kernel-v3" --lib
    run_cargo_test "process-vm" "process-vm"
    run_cargo_test "elf-user" "elf-user"
    run_cargo_test "drivers" "drivers"
    run_cargo_test "virtio-input" "virtio-input"
    run_cargo_test "data-disk" "data-disk"
    run_cargo_test "net-stack" "net-stack"
    run_cargo_test "gui --all-targets" "gui" --all-targets
    run_cargo_test "browser" "browser"
    run_cargo_test "web-client" "web-client"
    run_cargo_test "audio" "audio"
    run_cargo_test "capture" "capture"
    run_cargo_test "usb" "usb"
    run_cargo_test "pe-kernel" "pe-kernel"
    run_cargo_test "win-runtime" "win-runtime"
    run_cargo_test "win-gui" "win-gui"
    run_cargo_test "win32-shim" "win32-shim"
    log "all requested host tests passed"
}

run_build_and_pack() {
    check_resources "build"
    [[ -f "$ROOT/kernel-v3/Cargo.toml" ]] || die "kernel-v3/Cargo.toml not found"
    [[ -f "$ROOT/stage2-qa/make-stage2-esp.py" ]] || die "stage2-qa/make-stage2-esp.py not found"
    command -v cp >/dev/null 2>&1 || die "build: cp not found"

    log "BUILD kernel-v3 release x86_64-unknown-uefi --features uefi,gui (Cargo jobs=2, nice 10)"
    (
        # Run inside kernel-v3: its .cargo/config.toml defines the UEFI
        # getrandom backend for x86_64-unknown-uefi.
        cd -- "$ROOT/kernel-v3"
        nice -n 10 env CARGO_BUILD_JOBS=2 cargo build --release \
            --target x86_64-unknown-uefi --features uefi,gui --offline
    ) || die "UEFI build failed"
    [[ -f "$TARGET_EFI" ]] || die "build succeeded but EFI is missing: $TARGET_EFI"

    cp -- "$TARGET_EFI" "$BUILD_EFI"
    log "BUILD PASS: $BUILD_EFI ($(stat -c '%s' "$BUILD_EFI") bytes, sha256 $(sha256sum "$BUILD_EFI" | awk '{print $1}'))"

    log "PACK stage2-qa/dist from $BUILD_EFI"
    python3 "$ROOT/stage2-qa/make-stage2-esp.py" \
        --kernel "$BUILD_EFI" \
        --out-dir "$DIST_DIR" \
        --skip-qemu-note \
        || die "make-stage2-esp.py failed"

    log "CHECK artifact consistency"
    "$SCRIPT_DIR/check-rustos-artifacts.sh" \
        || die "artifact consistency check failed after repack"

    log "BUILD+PACK OK"
    log "EFI:   $BUILD_EFI"
    log "IMAGE: $DIST_IMAGE (sha256 $(sha256sum "$DIST_IMAGE" | awk '{print $1}'))"
}

QEMU_PID=""
WATCHDOG_PID=""
TIMEOUT_MARK=""

cleanup_qemu() {
    local rc=$?
    trap - EXIT INT TERM HUP
    if [[ -n "${WATCHDOG_PID:-}" ]] && kill -0 "$WATCHDOG_PID" 2>/dev/null; then
        kill -TERM "$WATCHDOG_PID" 2>/dev/null || true
        wait "$WATCHDOG_PID" 2>/dev/null || true
    fi
    WATCHDOG_PID=""
    if [[ -n "${QEMU_PID:-}" ]] && kill -0 "$QEMU_PID" 2>/dev/null; then
        kill -TERM "$QEMU_PID" 2>/dev/null || true
        sleep 1
        if kill -0 "$QEMU_PID" 2>/dev/null; then
            kill -KILL "$QEMU_PID" 2>/dev/null || true
        fi
        wait "$QEMU_PID" 2>/dev/null || true
    fi
    QEMU_PID=""
    if [[ -n "${TIMEOUT_MARK:-}" ]]; then
        rm -f -- "$TIMEOUT_MARK" 2>/dev/null || true
    fi
    exit "$rc"
}

run_qemu_smoke() {
    check_resources "qemu"
    "$SCRIPT_DIR/check-rustos-artifacts.sh" --quiet \
        || die "QEMU smoke: artifacts are stale/inconsistent; run --quick first"

    command -v "$QEMU" >/dev/null 2>&1 || die "qemu: executable not found: $QEMU"
    [[ -r "$OVMF" ]] || die "qemu: OVMF not readable: $OVMF"
    [[ -f "$DIST_IMAGE" ]] || die "qemu: image missing: $DIST_IMAGE"

    mkdir -p -- "$ARTIFACT_DIR"
    local stamp serial_log console_log
    stamp="$(date -u +%Y%m%dT%H%M%SZ)-$$"
    serial_log="$ARTIFACT_DIR/qemu-smp${SMP}-${stamp}.serial.log"
    console_log="$ARTIFACT_DIR/qemu-smp${SMP}-${stamp}.console.log"
    TIMEOUT_MARK="$ARTIFACT_DIR/.qemu-timeout-${stamp}"

    local net_args=()
    case "$QEMU_NET" in
        none) net_args=(-net none) ;;
        e1000) net_args=(-netdev user,id=net0 -device e1000,netdev=net0) ;;
        *) die "internal: unhandled QEMU_NET=$QEMU_NET" ;;
    esac

    log "QEMU smoke: smp=${SMP} accel=${QEMU_ACCEL} net=${QEMU_NET} timeout=${QEMU_TIMEOUT}s"
    log "QEMU serial log:  $serial_log"
    log "QEMU console log: $console_log"

    trap cleanup_qemu EXIT INT TERM HUP
    nice -n 10 "$QEMU" \
        -name "RustOS rebuild smoke" \
        -machine q35 \
        -accel "$QEMU_ACCEL" \
        -m 512M \
        -smp "$SMP" \
        -bios "$OVMF" \
        -drive "file=$DIST_IMAGE,format=raw,if=ide,index=0,snapshot=on,cache=none" \
        "${net_args[@]}" \
        -display none \
        -serial "file:$serial_log" \
        -monitor none \
        -no-reboot \
        >"$console_log" 2>&1 &
    QEMU_PID=$!

    (
        sleep "$QEMU_TIMEOUT"
        : > "$TIMEOUT_MARK"
        if kill -0 "$QEMU_PID" 2>/dev/null; then
            kill -TERM "$QEMU_PID" 2>/dev/null || true
            sleep 2
            kill -KILL "$QEMU_PID" 2>/dev/null || true
        fi
    ) &
    WATCHDOG_PID=$!

    local qemu_rc=0
    set +e
    wait "$QEMU_PID"
    qemu_rc=$?
    set -e
    QEMU_PID=""
    if [[ -n "$WATCHDOG_PID" ]]; then
        kill -TERM "$WATCHDOG_PID" 2>/dev/null || true
        wait "$WATCHDOG_PID" 2>/dev/null || true
        WATCHDOG_PID=""
    fi

    local timed_out=0
    if [[ -f "$TIMEOUT_MARK" ]]; then
        timed_out=1
    fi
    rm -f -- "$TIMEOUT_MARK" 2>/dev/null || true

    local failed=0
    if (( timed_out == 0 )) && (( qemu_rc != 0 )); then
        printf '[rebuild-rustos] QEMU exited early with status %s (console: %s)\n' \
            "$qemu_rc" "$console_log" >&2
        failed=1
    fi

    if [[ ! -s "$serial_log" ]]; then
        printf '[rebuild-rustos] QEMU serial log is empty: %s\n' "$serial_log" >&2
        failed=1
    fi

    if [[ -s "$serial_log" ]]; then
        if ! grep -aqF '[gui] desktop ready' "$serial_log"; then
            printf '[rebuild-rustos] missing marker: [gui] desktop ready\n' >&2
            failed=1
        fi
        if ! grep -aqF '[gui] splash' "$serial_log"; then
            printf '[rebuild-rustos] missing marker: [gui] splash\n' >&2
            failed=1
        fi
        if ! grep -aqE '\[perf\] ticks=[0-9]+' "$serial_log"; then
            printf '[rebuild-rustos] missing marker: [perf] ticks=...\n' >&2
            failed=1
        fi
        if (( SMP > 1 )); then
            if ! grep -aqE "\\[smp\\] cpu=${SMP} " "$serial_log"; then
                printf '[rebuild-rustos] missing SMP marker: [smp] cpu=%s ...\n' "$SMP" >&2
                failed=1
            fi
            if ! grep -aqF "[smp] bring-up done online=${SMP}" "$serial_log"; then
                printf '[rebuild-rustos] missing SMP marker: [smp] bring-up done online=%s\n' "$SMP" >&2
                failed=1
            fi
            if grep -aqE '\[smp\] (bring-up failed|AP[0-9]+ handshake timeout|AP[0-9]+ INIT/SIPI send failed)' "$serial_log"; then
                printf '[rebuild-rustos] SMP bring-up failure marker present\n' >&2
                failed=1
            fi
        fi
        if [[ "$QEMU_NET" == "e1000" ]] && ! grep -aqF '[net] READY driver=e1000' "$serial_log"; then
            printf '[rebuild-rustos] e1000 requested but [net] READY driver=e1000 is absent\n' >&2
            failed=1
        fi
        if grep -aqE 'RustOS KERNEL PANIC|KERNEL SELFTEST FAILED|CPU EXCEPTION|Triple fault' "$serial_log"; then
            printf '[rebuild-rustos] fatal kernel marker found in serial log\n' >&2
            failed=1
        fi
    fi

    if (( failed != 0 )); then
        printf '[rebuild-rustos] serial log kept at: %s\n' "$serial_log" >&2
        printf '[rebuild-rustos] console log kept at: %s\n' "$console_log" >&2
        exit 1
    fi

    log "QEMU smoke OK (timed_out=$timed_out, rc=$qemu_rc)"
    log "serial log: $serial_log"
}

if (( DO_TESTS != 0 )); then
    run_tests
fi
if (( DO_BUILD != 0 )); then
    run_build_and_pack
fi
if (( DO_QEMU != 0 )); then
    run_qemu_smoke
fi

log "done"
