#!/usr/bin/env bash
# Curve Optimizer stability test, one core at a time.
#
#   sudo tools/co-test.sh all <offset> [minutes]     test an all-core value on every core
#   sudo tools/co-test.sh core <n> <offset> [min]    set + test one core (per-core mode)
#
# Undervolt crashes mostly happen when ONE core boosts high under light or
# bursty load, not under full load, so each core gets single-threaded,
# stop-start load. Results go to /var/log/co_test.log. If the log ends with a
# "core N" line and no PASS/FAIL, that value froze the machine; omen-daemon
# then holds the tuning at next boot (omen-cli ryzen resume to re-enable).
set -uo pipefail

LOG=/var/log/co_test.log
[[ $EUID -eq 0 ]] || { echo "run as root (sudo)"; exit 1; }
command -v stress-ng >/dev/null || { echo "install stress-ng first"; exit 1; }
command -v omen-cli >/dev/null || { echo "omen-cli not found; install OMEN Control first"; exit 1; }

log() { echo "$(date '+%F %T') $*" | tee -a "$LOG"; sync; }

# first logical CPU of each physical core, indexed like the SMU (0..N-1)
mapfile -t CORE_CPUS < <(
    for c in /sys/devices/system/cpu/cpu[0-9]*; do
        echo "$(cat "$c/topology/core_id") ${c##*cpu}"
    done | sort -n -k1,1 -k2,2 | awk '!seen[$1]++ {print $2}'
)

stress_core() {   # $1 = core index, $2 = minutes
    local cpu="${CORE_CPUS[$1]}" end=$((SECONDS + $2 * 60))
    log "core $1 (cpu$cpu)"
    while (( SECONDS < end )); do
        stress-ng --cpu 1 --taskset "$cpu" --verify --timeout $((RANDOM % 3 + 1))s -q ||
            { log "FAIL core $1"; return 1; }
        sleep "0.$((RANDOM % 9 + 1))"
    done
}

case "${1:-}" in
    all)
        off="${2:?offset}"; min="${3:-5}"
        omen-cli ryzen co all "$off" || exit 1
        log "START all-core $off, ${min} min per core"
        for i in "${!CORE_CPUS[@]}"; do stress_core "$i" "$min" || exit 1; done
        log "PASS all-core $off" ;;
    core)
        core="${2:?core}"; off="${3:?offset}"; min="${4:-10}"
        omen-cli ryzen co core "$core" "$off" || exit 1
        log "START core $core at $off, $min min"
        stress_core "$core" "$min" || exit 1
        log "PASS core $core at $off" ;;
    *)
        sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
