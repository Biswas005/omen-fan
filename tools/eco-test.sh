#!/usr/bin/env bash
# Compare the Eco thermal codes on an OMEN (Omen V1 thermal policy):
#   Balanced, Eco sent as 0x100 (firmware gets 0x00), Eco sent as 0x50
#   (mainline's value), and Performance.
#
# For each mode it records what the firmware set (power limits from ryzenadj,
# GPU power limit, EC thermal register) and what that does under a 25 s
# all-core load (package watts, fan RPM, temperature).
#
#   sudo tools/eco-test.sh            (about 4 minutes; plug in the charger)
#
# omen-daemon and power-profiles-daemon are paused during the test and
# everything is put back afterwards. Needs OMEN Control's hp-wmi driver
# (with the omen_eco_code parameter).
set -Eeuo pipefail

ROOT="${ECO_TEST_ROOT:-}"          # test hook: prefix for /sys paths
LOAD_SECS="${ECO_TEST_LOAD:-25}"
SETTLE_SECS="${ECO_TEST_SETTLE:-8}"
COOL_SECS="${ECO_TEST_COOL:-20}"

PP="$ROOT/sys/firmware/acpi/platform_profile"
PP_CHOICES="$ROOT/sys/firmware/acpi/platform_profile_choices"
PARAM="$ROOT/sys/module/hp_wmi/parameters/omen_eco_code"
RAW="$ROOT/sys/devices/platform/hp-wmi/thermal_profile_raw"

die() { printf ' ✗ %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

if [[ $EUID -ne 0 && -z $ROOT ]]; then exec sudo "$0" "$@"; fi

[[ -w $PP ]] || die "no platform profile at $PP"
[[ -f $PARAM && -f $RAW ]] ||
    die "OMEN Control's hp-wmi driver isn't loaded (no omen_eco_code). Run 'sudo ./setup.sh' and reboot if it says hp-wmi is busy."

RYZENADJ="${RYZENADJ:-$(command -v ryzenadj || true)}"
DAEMON="$(command -v omen-daemon || true)"

user_home() {
    local u="${SUDO_USER:-$(id -un)}"
    getent passwd "$u" | cut -d: -f6
}
OUT="${ECO_TEST_OUT:-$(user_home)/omen-eco-test.txt}"

hwmon_named() { # NAME -> first hwmon dir with that name
    local d
    for d in "$ROOT"/sys/class/hwmon/hwmon*; do
        [[ $(cat "$d/name" 2>/dev/null) == "$1" ]] && { echo "$d"; return 0; }
    done
    return 1
}
HP_HWMON="$(hwmon_named hp || true)"
K10="$(hwmon_named k10temp || true)"
RAPL="$ROOT/sys/class/powercap/intel-rapl:0/energy_uj"

fan_rpm() {
    local f out=""
    for f in "$HP_HWMON"/fan1_input "$HP_HWMON"/fan2_input; do
        [[ -r $f ]] && out+="$(cat "$f")/"
    done
    echo "${out%/}"
}
cpu_temp() { [[ -n $K10 && -r $K10/temp1_input ]] && echo $(($(cat "$K10/temp1_input") / 1000)) || echo "?"; }

adj_field() { # TABLE-NAME -> value from `ryzenadj -i`
    [[ -n $RYZENADJ ]] || { echo "?"; return; }
    "$RYZENADJ" -i 2>/dev/null | awk -F'|' -v k="$1" '
        { n=$2; gsub(/^ +| +$/, "", n) }
        n == k { v=$3; gsub(/ /, "", v); printf "%.0f", v; found=1; exit }
        END { if (!found) printf "?" }'
}
gpu_limit() {
    have nvidia-smi || { echo "-"; return; }
    nvidia-smi --query-gpu=power.limit --format=csv,noheader,nounits 2>/dev/null | head -1 | awk '{printf "%.0f", $1}' || echo "-"
}
on_ac() {
    local s
    for s in "$ROOT"/sys/class/power_supply/*; do
        [[ $(cat "$s/type" 2>/dev/null) == Mains && $(cat "$s/online" 2>/dev/null) == 1 ]] && return 0
    done
    return 1
}

# ------------------------------------------------------- pause and restore ---
ORIG_PROFILE="$(cat "$PP")"
ORIG_CODE="$(cat "$PARAM")"
DAEMONS=()
for svc in omen-daemon power-profiles-daemon tuned-ppd; do
    if [[ -z $ROOT ]] && systemctl is-active --quiet "$svc" 2>/dev/null; then
        DAEMONS+=("$svc")
    fi
done
restore() {
    echo "$ORIG_CODE" > "$PARAM" 2>/dev/null || true
    echo "$ORIG_PROFILE" > "$PP" 2>/dev/null || true
    local svc
    for svc in "${DAEMONS[@]}"; do systemctl start "$svc" 2>/dev/null || true; done
    pkill -f 'omen-daemon --stress' 2>/dev/null || true
    jobs -p | xargs -r kill 2>/dev/null || true
}
trap restore EXIT
for svc in "${DAEMONS[@]}"; do systemctl stop "$svc"; done
# Firmware fan control, so the fans show what each mode does.
[[ -w $HP_HWMON/pwm1_enable ]] && echo 2 > "$HP_HWMON/pwm1_enable" 2>/dev/null || true

ECO_NAME=cool
grep -qw cool "$PP_CHOICES" || ECO_NAME=low-power

# --------------------------------------------------------------- the load ---
load_and_measure() { # -> "watts fans temp"
    local e0 e1 t0 t1 pids=() c n
    n="$(nproc)"
    for ((c = 0; c < n; c++)); do
        if [[ -n $DAEMON ]]; then
            taskset -c "$c" "$DAEMON" --stress "$LOAD_SECS" >/dev/null 2>&1 &
        else
            taskset -c "$c" yes >/dev/null 2>&1 &
        fi
        pids+=($!)
    done
    # Measure the last 15 s, after boost settles into the sustained limit.
    sleep $((LOAD_SECS > 15 ? LOAD_SECS - 15 : 0))
    e0="$(cat "$RAPL" 2>/dev/null || echo)"; t0="$(date +%s%N)"
    sleep $((LOAD_SECS > 15 ? 14 : LOAD_SECS))
    e1="$(cat "$RAPL" 2>/dev/null || echo)"; t1="$(date +%s%N)"
    local fans temp watts="?"
    fans="$(fan_rpm)"; temp="$(cpu_temp)"
    if [[ -n $e0 && -n $e1 && $e1 -ge $e0 ]]; then
        watts="$(awk -v e="$((e1 - e0))" -v t="$((t1 - t0))" 'BEGIN { printf "%.1f", (e / 1e6) / (t / 1e9) }')"
    fi
    kill "${pids[@]}" 2>/dev/null || true
    wait "${pids[@]}" 2>/dev/null || true
    echo "$watts ${fans:--} $temp"
}

run_mode() { # LABEL PROFILE [CODE]
    local label=$1 profile=$2 code=${3:-}
    [[ -n $code ]] && echo "$code" > "$PARAM"
    # Go through balanced first so the firmware gets a fresh write.
    echo balanced > "$PP"; sleep 2
    [[ $profile != balanced ]] && echo "$profile" > "$PP"
    sleep "$SETTLE_SECS"
    local raw stapm fast slow thm gpu idle_fans
    raw="$(cat "$RAW" 2>/dev/null || echo '?')"
    stapm="$(adj_field 'STAPM LIMIT')"; fast="$(adj_field 'PPT LIMIT FAST')"
    slow="$(adj_field 'PPT LIMIT SLOW')"; thm="$(adj_field 'THM LIMIT CORE')"
    gpu="$(gpu_limit)"; idle_fans="$(fan_rpm)"
    printf '   %-15s measuring under load…\r' "$label" >&2
    local w f t
    read -r w f t < <(load_and_measure)
    printf '%-15s %-28s %5s %5s %5s %4s %5s | %6s %-11s %4s %-11s\n' \
        "$label" "$raw" "$stapm" "$fast" "$slow" "$thm" "$gpu" "$w" "$f" "$t" "${idle_fans:--}" | tee -a "$OUT"
    sleep "$COOL_SECS"
}

# ------------------------------------------------------------------ run it ---
: > "$OUT"
{
    echo "OMEN Control Eco test  $(date '+%F %T')"
    echo "board $(cat "$ROOT/sys/class/dmi/id/board_name" 2>/dev/null)  kernel $(uname -r)  hp-wmi $(cat "$ROOT/sys/module/hp_wmi/version" 2>/dev/null)"
    echo "choices: $(cat "$PP_CHOICES")   Eco written as: $ECO_NAME"
    on_ac && echo "power: charger connected" || echo "power: ON BATTERY (results are less useful; plug in the charger)"
    [[ -n $RYZENADJ ]] || echo "ryzenadj not found: limit columns show ?"
    echo
    echo "                                              power limits (W, °C)      |      under ${LOAD_SECS}s all-core load"
    printf '%-15s %-28s %5s %5s %5s %4s %5s | %6s %-11s %4s %-11s\n' \
        mode "driver (policy/sent/ec)" STAPM FAST SLOW TCTL "GPU" "CPU W" "fans rpm" "°C" "idle fans"
} | tee -a "$OUT"

run_mode "Balanced" balanced
run_mode "Eco @ 0x100" "$ECO_NAME" 0x100
run_mode "Eco @ 0x50" "$ECO_NAME" 0x50
run_mode "Performance" performance

echo | tee -a "$OUT"
echo "Saved to $OUT (settings and daemons are put back now)." | tee -a "$OUT"
