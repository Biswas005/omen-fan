#!/usr/bin/env bash
# OMEN Control all-in-one installer and updater.
#
#   sudo ./setup.sh                       install (or reinstall) from this folder
#   sudo omen-control-setup update        update to the latest version
#   sudo omen-control-setup uninstall     remove everything (add --purge for settings)
#   omen-control-setup status             show what is installed
#   omen-control-setup check              list requirements: found (used) or missing
#   sudo omen-control-setup auto-update on|off
#
# Flags: --yes (no questions), --quiet, --no-driver, --no-ryzenadj,
#        --prebuilt (use binaries next to this script), --force, --purge
set -Eeuo pipefail

REPO="Biswas005/omen-control"
DKMS_NAME="omen-control-hp-wmi"
CONF_DIR="/etc/omen-control"
CONF="$CONF_DIR/install.conf"
STATE_DIR="/var/lib/omen-fand"   # kept from omen-fan: settings carry over
OLD_CONF_DIR="/etc/omen-fan"      # omen-fan (the name before 3.1)
TARBALL="omen-control-x86_64-unknown-linux-gnu.tar.gz"
SCRIPT_DIR="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)"

YES=0 QUIET=0 NO_DRIVER=0 NO_RYZENADJ=0 PREBUILT=0 FORCE=0 PURGE=0
CMD=""
ARGS=()
SRC_DIR="$SCRIPT_DIR"
CHECK_ONLY=0      # `check`: report requirements, install nothing
REQ_MISSING=()    # requirements that are missing (check) or failed to install
APT_UPDATED=0
RYZENADJ=""       # the ryzenadj omen-daemon will run
# Where omen-daemon finds ryzenadj by itself (its own list + systemd's PATH).
RYZENADJ_STD=(/usr/local/sbin/ryzenadj /usr/local/bin/ryzenadj /usr/sbin/ryzenadj /usr/bin/ryzenadj)
RYZENADJ_DROPIN=/etc/systemd/system/omen-daemon.service.d/ryzenadj.conf

# ---------------------------------------------------------------- helpers ---
if [[ -t 1 ]]; then
    C_R=$'\e[0m' C_B=$'\e[1m' C_O=$'\e[38;5;209m' C_G=$'\e[38;5;114m' C_Y=$'\e[38;5;221m' C_E=$'\e[38;5;203m'
else
    C_R="" C_B="" C_O="" C_G="" C_Y="" C_E=""
fi
log()  { [[ $QUIET == 1 ]] || printf '%s==>%s %s\n' "$C_O" "$C_R" "$*"; }
ok()   { [[ $QUIET == 1 ]] || printf '%s ✓%s %s\n' "$C_G" "$C_R" "$*"; }
warn() { printf '%s !%s %s\n' "$C_Y" "$C_R" "$*" >&2; }
die()  { printf '%s ✗ %s%s\n' "$C_E" "$*" "$C_R" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }
join_by() { local sep=$1 out=$2; shift 2 || return 0; for x in "$@"; do out+="$sep$x"; done; printf '%s' "$out"; }

# ask "question" default(y|n) -> 0 for yes
ask() {
    local q="$1" def="${2:-n}" reply
    if [[ $YES == 1 ]]; then [[ $def == y ]]; return; fi
    if [[ ! -t 0 ]]; then [[ $def == y ]]; return; fi
    local hint="[y/N]"; [[ $def == y ]] && hint="[Y/n]"
    read -r -p "$C_B?$C_R $q $hint " reply || reply=""
    reply="${reply:-$def}"
    [[ ${reply,,} == y* ]]
}

need_root() {
    if [[ $EUID -ne 0 ]]; then
        have sudo || die "run this as root"
        exec sudo --preserve-env=HOME "$0" "$CMD" "${ARGS[@]}"
    fi
}

# The user that owns the build (never build Rust as root).
build_user() {
    if [[ $EUID -ne 0 ]]; then
        id -un
    elif [[ -n ${SUDO_USER:-} && $SUDO_USER != root ]]; then
        echo "$SUDO_USER"
    else
        stat -c %U "$SRC_DIR"
    fi
}

# Run as the build user with rustup's cargo on PATH (fish/zsh users don't
# get it from a bash login shell).
as_user() {
    local u; u="$(build_user)"
    local cmd="export PATH=\"\$HOME/.cargo/bin:\$PATH\"; $1"
    if [[ $u == root || $u == "$(id -un)" ]]; then bash -lc "$cmd"; else sudo -u "$u" -H bash -lc "$cmd"; fi
}

workspace_version() {
    grep -m1 '^version' "$1/Cargo.toml" | cut -d'"' -f2
}

installed_version() {
    local c=$CONF
    [[ -f $c ]] || c="$OLD_CONF_DIR/install.conf"
    [[ -f $c ]] && grep -m1 '^VERSION=' "$c" | cut -d= -f2 || true
}

load_conf() {
    # An install from before the rename still has its config under omen-fan.
    [[ -f $CONF || ! -f $OLD_CONF_DIR/install.conf ]] || CONF="$OLD_CONF_DIR/install.conf"
    [[ -f $CONF ]] || die "OMEN Control is not installed (no $CONF). Run setup.sh from a checkout first."
    # shellcheck disable=SC1090
    source "$CONF"
}

is_ostree() { [[ -f /run/ostree-booted ]]; }

pkg_manager() {
    if is_ostree; then echo ostree
    elif have pacman; then echo pacman
    elif have apt-get; then echo apt
    elif have dnf; then echo dnf
    elif have zypper; then echo zypper
    else echo unknown
    fi
}

# Kernel headers package for the running kernel.
headers_pkg() {
    local kver; kver="$(uname -r)"
    case "$(pkg_manager)" in
        pacman)
            local base="/usr/lib/modules/$kver/pkgbase"
            if [[ -f $base ]]; then echo "$(cat "$base")-headers"; else echo linux-headers; fi ;;
        apt) echo "linux-headers-$kver" ;;
        dnf) echo "kernel-devel-$kver" ;;
        zypper) echo kernel-default-devel ;;
    esac
}

pkg_install() {
    [[ $# -gt 0 ]] || return 0
    log "Installing packages: $*"
    case "$(pkg_manager)" in
        pacman) pacman -S --needed --noconfirm "$@" ;;
        apt)
            [[ $APT_UPDATED == 1 ]] || { apt-get update -qq; APT_UPDATED=1; }
            DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$@" ;;
        dnf) dnf install -y -q "$@" ;;
        zypper) zypper --non-interactive install "$@" ;;
        *) warn "Unknown package manager; please install: $*"; return 1 ;;
    esac
}

# pkg_for PACMAN APT DNF ZYPPER -> the package name(s) for this distro
pkg_for() {
    case "$(pkg_manager)" in
        pacman) echo "$1" ;; apt) echo "$2" ;; dnf) echo "$3" ;; zypper) echo "$4" ;;
    esac
}

# Is a package in the distro's repositories?
pkg_available() {
    case "$(pkg_manager)" in
        pacman) pacman -Si "$1" >/dev/null 2>&1 ;;
        apt) apt-cache show "$1" >/dev/null 2>&1 ;;
        dnf) dnf -q list --available "$1" >/dev/null 2>&1 ;;
        zypper) zypper -q --non-interactive info "$1" 2>/dev/null | grep -q '^Name' ;;
        *) return 1 ;;
    esac
}

# Install an AUR package with the user's helper (paru or yay), if they have one.
aur_install() {
    local helper
    [[ $(build_user) == root ]] && return 1   # AUR helpers refuse to run as root
    for helper in paru yay; do
        as_user "command -v $helper" >/dev/null 2>&1 || continue
        as_user "$helper -S --needed --noconfirm $1" && return 0
    done
    return 1
}

clang_kernel() { grep -qi clang /proc/version; }

# -------------------------------------------------------------- migration ---
# omen-fan was renamed OMEN Control (omen-control) in 3.1. Take over an
# omen-fan install: drop its old names; settings stay in $STATE_DIR.
AUTO_UPDATE_WAS_ON=0
remove_old_names() {
    local v
    systemctl is-enabled --quiet omen-fan-update.timer 2>/dev/null && AUTO_UPDATE_WAS_ON=1
    systemctl disable --now omen-fan-update.timer 2>/dev/null || true
    rm -f /etc/systemd/system/omen-fan-update.service /etc/systemd/system/omen-fan-update.timer
    rm -f /usr/share/applications/omen-fan.desktop /usr/share/icons/hicolor/scalable/apps/omen-fan.svg
    rm -f /etc/modules-load.d/omen-fan.conf
    if [[ -f /etc/modules-load.d/omen-fan-ryzen_smu.conf ]]; then
        mv /etc/modules-load.d/omen-fan-ryzen_smu.conf /etc/modules-load.d/omen-control-ryzen_smu.conf
    fi
    if have dkms; then
        for v in $(dkms status 2>/dev/null | awk -F'[/,: ]+' '$1=="omen-fan-hp-wmi"{print $2}' | sort -u); do
            dkms remove "omen-fan-hp-wmi/$v" --all >/dev/null 2>&1 || true
        done
    fi
    rm -rf /usr/src/omen-fan-hp-wmi-* /lib/modules/*/updates/omen-fan /opt/omen-fan "$OLD_CONF_DIR"
    sed -i 's/^Icon=omen-fan$/Icon=omen-control/' /home/*/.config/autostart/omen-tray.desktop 2>/dev/null || true
}

# -------------------------------------------------------------- conflicts ---
check_conflicts() {
    if systemctl is-enabled --quiet omen-space-daemon.service 2>/dev/null ||
        systemctl is-active --quiet omen-space-daemon.service 2>/dev/null; then
        warn "OMEN Space's daemon is enabled. Two daemons fighting over the fans and profiles is a bad idea."
        if ask "Disable omen-space-daemon.service?" y; then
            systemctl disable --now omen-space-daemon.service || true
            ok "omen-space-daemon disabled (re-enable with: systemctl enable --now omen-space-daemon)"
        fi
    fi
    if have dkms && dkms status 2>/dev/null | grep -q '^hp-omen-extra'; then
        warn "OMEN Space's DKMS driver (hp-omen-extra) is installed; it ships its own hp-wmi.ko."
        if ask "Remove it so OMEN Control's drivers are used?" y; then
            local v
            for v in $(dkms status 2>/dev/null | awk -F'[/,: ]+' '/^hp-omen-extra/{print $2}' | sort -u); do
                dkms remove "hp-omen-extra/$v" --all || true
            done
            ok "Removed OMEN Space's DKMS driver"
        fi
    fi
    # Modules from the old omen-fan 1.x install.sh (no DKMS).
    local old
    for old in /lib/modules/*/updates/hp-wmi.ko; do
        [[ -e $old ]] || continue
        log "Removing old manually installed module $old"
        rm -f "$old"
    done
}

# ----------------------------------------------------------- requirements ---
# Every requirement is checked first. Whatever is already installed is used
# as it is; only what's missing gets installed (or, for `check`, listed).

req_row() { # STATE LABEL DETAIL   STATE: ok | new | miss | warn | skip
    local sym col
    case $1 in
        ok) [[ $QUIET == 1 ]] && return; sym="✓" col=$C_G ;;
        new) sym="+" col=$C_O ;;
        miss) sym="✗" col=$C_E ;;
        warn) sym="!" col=$C_Y ;;
        *) [[ $QUIET == 1 ]] && return; sym="–" col="" ;;
    esac
    printf '  %s%s%s %-15s %s\n' "$col" "$sym" "$C_R" "$2" "$3"
}

# Missing and we may not install (check mode): record it, return 1.
req_missing() { # LABEL WHAT
    REQ_MISSING+=("$1")
    if [[ $CHECK_ONLY == 1 ]]; then req_row miss "$1" "missing → setup installs $2"
    else req_row miss "$1" "could not install $2; install it yourself and rerun"; fi
    return 1
}

# need_tool LABEL COMMAND PACMAN APT DNF ZYPPER
need_tool() {
    local label=$1 cmd=$2 pkg pkgs
    if have "$cmd"; then req_row ok "$label" "$(command -v "$cmd")"; return 0; fi
    pkg="$(pkg_for "$3" "$4" "$5" "$6")"
    [[ $CHECK_ONLY == 1 || -z $pkg ]] && { req_missing "$label" "${pkg:-it}"; return; }
    read -ra pkgs <<<"$pkg"
    if pkg_install "${pkgs[@]}" && have "$cmd"; then
        req_row new "$label" "installed ($pkg)"
    else
        req_missing "$label" "$pkg"
    fi
}

req_rust() {
    local need="1.85" cur where
    cur="$(as_user 'rustc --version 2>/dev/null' | awk '{print $2}')" || true
    if [[ -n $cur ]] && printf '%s\n%s\n' "$need" "$cur" | sort -V -C; then
        where="$(as_user 'command -v rustc' 2>/dev/null)" || true
        req_row ok "Rust" "rustc $cur ($where)"
        return 0
    fi
    if [[ $CHECK_ONLY == 1 ]]; then
        req_missing "Rust" "${cur:+a newer }Rust ≥ $need with rustup${cur:+ (found $cur)}"
        return
    fi
    if [[ -n $cur ]] && as_user 'command -v rustup' >/dev/null 2>&1; then
        log "Rust $cur is too old (need $need); updating with rustup"
        as_user 'rustup update stable' || { req_missing "Rust" "Rust ≥ $need"; return; }
    else
        log "Installing Rust (rustup) for user $(build_user)"
        as_user 'curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal' ||
            { req_missing "Rust" "rustup"; return; }
    fi
    req_row new "Rust" "rustc $(as_user 'rustc --version' | awk '{print $2}') (rustup)"
}

req_headers() {
    local kver; kver="$(uname -r)"
    if [[ -d /lib/modules/$kver/build ]]; then req_row ok "kernel headers" "$kver"; return 0; fi
    local hp; hp="$(headers_pkg)"
    [[ $CHECK_ONLY == 1 || -z $hp ]] && { req_missing "kernel headers" "${hp:-headers for $kver}"; return; }
    pkg_install "$hp" || true
    if [[ -d /lib/modules/$kver/build ]]; then req_row new "kernel headers" "installed ($hp)"
    else req_missing "kernel headers" "$hp (or reboot into the newest kernel first)"; fi
}

req_clang() {
    clang_kernel || return 0
    if have clang && have ld.lld; then req_row ok "clang + lld" "$(command -v clang), kernel built with clang"; return 0; fi
    [[ $CHECK_ONLY == 1 ]] && { req_missing "clang + lld" "clang lld llvm"; return; }
    pkg_install clang lld llvm || true
    if have clang && have ld.lld; then req_row new "clang + lld" "installed"
    else req_missing "clang + lld" "clang lld llvm"; fi
}

req_dkms() {
    if have dkms; then req_row ok "dkms" "$(dkms --version 2>/dev/null | head -1)"; return 0; fi
    if [[ $CHECK_ONLY == 1 ]]; then req_row warn "dkms" "missing → setup installs dkms (without it: rebuild after each kernel update)"; return 0; fi
    if pkg_install dkms && have dkms; then req_row new "dkms" "installed"
    else req_row warn "dkms" "not available; modules are built for this kernel only"; fi
}

# ryzenadj --------------------------------------------------------------------
find_ryzenadj() {
    local p u home
    for p in "${RYZENADJ_STD[@]}" /opt/*/ryzenadj /opt/*/bin/ryzenadj; do
        [[ -f $p && -x $p ]] && { echo "$p"; return 0; }
    done
    p="$(command -v ryzenadj 2>/dev/null)" && [[ -n $p ]] && { echo "$p"; return 0; }
    u="$(build_user)"
    home="$(getent passwd "$u" | cut -d: -f6)"
    for p in "$home/.local/bin/ryzenadj" "$home/bin/ryzenadj" "$home/.bin/ryzenadj"; do
        [[ -f $p && -x $p ]] && { echo "$p"; return 0; }
    done
    return 1
}

build_ryzenadj() {
    log "Building ryzenadj from source (github.com/FlyGoat/RyzenAdj)"
    local deps
    deps="$(pkg_for "cmake pciutils git base-devel" "cmake libpci-dev git build-essential" \
        "cmake pciutils-devel git gcc-c++ make" "cmake pciutils-devel git gcc-c++ make")"
    [[ -n $deps ]] || { warn "Unknown distro: install ryzenadj from https://github.com/FlyGoat/RyzenAdj"; return 1; }
    local pkgs; read -ra pkgs <<<"$deps"
    pkg_install "${pkgs[@]}" || return 1
    local tmp rc=0; tmp="$(mktemp -d)"
    git clone -q --depth 1 https://github.com/FlyGoat/RyzenAdj "$tmp/RyzenAdj" &&
        cmake -S "$tmp/RyzenAdj" -B "$tmp/build" -DCMAKE_BUILD_TYPE=Release >/dev/null &&
        make -C "$tmp/build" -j"$(nproc)" >/dev/null &&
        install -Dm755 "$tmp/build/ryzenadj" /usr/local/bin/ryzenadj || rc=1
    rm -rf "$tmp"
    return $rc
}

install_ryzenadj() {
    case "$(pkg_manager)" in
        pacman)
            pkg_available ryzenadj && pkg_install ryzenadj && return 0
            aur_install ryzenadj && return 0
            aur_install ryzenadj-git && return 0 ;;
        apt|dnf|zypper)
            pkg_available ryzenadj && pkg_install ryzenadj && return 0 ;;
    esac
    build_ryzenadj
}

req_ryzenadj() {
    [[ $NO_RYZENADJ == 1 ]] && { req_row skip "ryzenadj" "skipped (--no-ryzenadj)"; return 0; }
    grep -q AuthenticAMD /proc/cpuinfo || { req_row skip "ryzenadj" "not needed (not an AMD CPU)"; return 0; }

    if RYZENADJ="$(find_ryzenadj)"; then
        # The daemon runs as root: never run a copy that a normal user can
        # replace (judge the real file behind any symlink, and its folder).
        local real; real="$(readlink -f "$RYZENADJ")"
        if [[ $(stat -c %u "$real") != 0 || $(stat -c %u "$(dirname "$real")") != 0 ]]; then
            if [[ $CHECK_ONLY == 1 ]]; then
                req_row ok "ryzenadj" "$real (setup copies it to /usr/local/bin for the daemon)"
                return 0
            fi
            rm -f /usr/local/bin/ryzenadj   # may be the symlink itself
            install -Dm755 -o root -g root "$real" /usr/local/bin/ryzenadj
            req_row ok "ryzenadj" "$real → copied to /usr/local/bin/ryzenadj (root-owned) for the daemon"
            RYZENADJ=/usr/local/bin/ryzenadj
        else
            req_row ok "ryzenadj" "$RYZENADJ"
        fi
        return 0
    fi

    if [[ $CHECK_ONLY == 1 ]]; then req_missing "ryzenadj" "ryzenadj (distro package, AUR or source)"; return; fi
    if ! ask "ryzenadj is missing (needed for Curve Optimizer and power limits). Install it?" y; then
        req_row warn "ryzenadj" "not installed; CPU Tuning stays unavailable"
        return 0
    fi
    if install_ryzenadj && RYZENADJ="$(find_ryzenadj)"; then
        req_row new "ryzenadj" "installed: $RYZENADJ"
    else
        RYZENADJ=""
        req_missing "ryzenadj" "ryzenadj (https://github.com/FlyGoat/RyzenAdj)"
    fi
}

# SMU access: ryzenadj uses the ryzen_smu kernel module when it is loaded and
# falls back to PCI + /dev/mem otherwise (blocked by lockdown/Secure Boot and
# by kernels without iomem=relaxed).
SMU_STATE="" SMU_DETAIL=""
smu_probe() {
    local out
    out="$(timeout 15 "$RYZENADJ" -i 2>&1)" || true
    local fam ver via="PCI + /dev/mem"
    fam="$(grep -m1 '^CPU Family' <<<"$out" | cut -d: -f2 | xargs)" || true
    ver="$(grep -m1 '^Version' <<<"$out" | cut -d: -f2 | xargs)" || true
    grep -qi 'compatible ryzen_smu' <<<"$out" && [[ -d /sys/kernel/ryzen_smu_drv ]] && via="ryzen_smu module"
    if grep -qiE 'unable to init|unable to get mp1|not writeable|failed to init' <<<"$out" || [[ -z $fam ]]; then
        SMU_STATE=none
        SMU_DETAIL="$(grep -m1 -iE 'not writeable|secure boot' <<<"$out" ||
            grep -m1 -iE 'unable|fail' <<<"$out" || echo "no answer from ryzenadj")"
    elif grep -q 'PM Table Version' <<<"$out"; then
        SMU_STATE=full SMU_DETAIL="${fam} via ${via}${ver:+, ryzenadj $ver}"
    else
        # Settings go through the SMU mailbox; only the read-out table failed.
        SMU_STATE=partial SMU_DETAIL="${fam} via ${via}${ver:+, ryzenadj $ver} (settings work, live readings don't)"
    fi
}

ryzen_smu_autoload() {
    grep -qsx 'ryzen_smu' /etc/modules-load.d/*.conf /usr/lib/modules-load.d/*.conf && return 0
    echo ryzen_smu > /etc/modules-load.d/omen-control-ryzen_smu.conf
}

install_ryzen_smu() {
    case "$(pkg_manager)" in
        pacman)
            pkg_available ryzen_smu-dkms-git && pkg_install ryzen_smu-dkms-git && return 0
            aur_install ryzen_smu-dkms-git && return 0 ;;
    esac
    have dkms && have make || return 1
    have git || pkg_install git || return 1
    log "Building ryzen_smu with DKMS (github.com/amkillam/ryzen_smu)"
    local v
    for v in $(dkms status 2>/dev/null | awk -F'[/,: ]+' '$1=="ryzen_smu"{print $2}' | sort -u); do
        dkms remove "ryzen_smu/$v" --all >/dev/null 2>&1 || true   # a broken earlier attempt
    done
    local tmp rc=0; tmp="$(mktemp -d)"
    git clone -q --depth 1 https://github.com/amkillam/ryzen_smu "$tmp/ryzen_smu" || rc=1
    if [[ $rc == 0 ]]; then
        if clang_kernel; then (cd "$tmp/ryzen_smu" && LLVM=1 make dkms-install) || rc=1
        else (cd "$tmp/ryzen_smu" && make dkms-install) || rc=1; fi
    fi
    rm -rf "$tmp"
    return $rc
}

load_ryzen_smu() { # MESSAGE-ON-SUCCESS
    if modprobe ryzen_smu 2>/dev/null; then
        req_row new "ryzen_smu" "$1"
    else
        req_row warn "ryzen_smu" "installed; loads after a reboot (with Secure Boot on, after DKMS's key is enrolled)"
    fi
}

req_smu() {
    [[ -n $RYZENADJ ]] || return 0
    if [[ $EUID -ne 0 ]]; then
        local m="not loaded"; [[ -d /sys/kernel/ryzen_smu_drv ]] && m="loaded"
        req_row skip "SMU access" "run as root to test (ryzen_smu module $m)"
        return 0
    fi
    smu_probe
    if [[ $SMU_STATE == full ]]; then
        [[ -d /sys/kernel/ryzen_smu_drv ]] && [[ $CHECK_ONLY == 0 ]] && ryzen_smu_autoload
        req_row ok "SMU access" "$SMU_DETAIL"
        return 0
    fi

    # Not (fully) reachable: the ryzen_smu module is the fix.
    if [[ ! -d /sys/kernel/ryzen_smu_drv ]]; then
        if modinfo ryzen_smu >/dev/null 2>&1; then
            if [[ $CHECK_ONLY == 1 ]]; then req_row warn "SMU access" "$SMU_DETAIL — ryzen_smu is installed but not loaded; setup loads it"; return 0; fi
            ryzen_smu_autoload
            load_ryzen_smu "loaded"
        elif [[ $CHECK_ONLY == 1 ]]; then
            req_row warn "SMU access" "${SMU_DETAIL} — setup installs the ryzen_smu module"
            return 0
        elif ask "ryzenadj can't fully reach the SMU. Install the ryzen_smu kernel module?" y; then
            if install_ryzen_smu; then
                ryzen_smu_autoload
                load_ryzen_smu "installed and loaded"
            else
                req_row warn "ryzen_smu" "could not install it (see github.com/amkillam/ryzen_smu)"
            fi
        fi
        smu_probe
    fi
    case $SMU_STATE in
        full) req_row ok "SMU access" "$SMU_DETAIL" ;;
        partial) req_row warn "SMU access" "$SMU_DETAIL" ;;
        *) req_row warn "SMU access" "$SMU_DETAIL — CPU Tuning won't work; the ryzen_smu module or the iomem=relaxed boot option fixes it" ;;
    esac
}

# Point omen-daemon at a ryzenadj outside its own search path.
ryzenadj_dropin() {
    local p
    if [[ -z $RYZENADJ ]]; then rm -f "$RYZENADJ_DROPIN"; return; fi
    for p in "${RYZENADJ_STD[@]}"; do
        [[ $RYZENADJ == "$p" ]] && { rm -f "$RYZENADJ_DROPIN"; return; }
    done
    install -d "$(dirname "$RYZENADJ_DROPIN")"
    printf '[Service]\nEnvironment=OMEN_RYZENADJ=%s\n' "$RYZENADJ" > "$RYZENADJ_DROPIN"
}

check_requirements() {
    log "Checking requirements (anything already installed is used as it is)"
    if have systemctl; then req_row ok "systemd" "$(systemctl --version | head -1)"
    else REQ_MISSING+=("systemd"); req_row miss "systemd" "OMEN Control needs systemd"; fi
    req_row ok "package manager" "$(pkg_manager)"
    need_tool "taskset" taskset util-linux util-linux util-linux util-linux || true
    need_tool "curl" curl curl curl curl curl || true
    if [[ $PREBUILT == 0 ]]; then
        need_tool "C compiler" cc base-devel build-essential "gcc make" "gcc make" || true
        req_rust || true
    fi
    if [[ $NO_DRIVER == 1 ]]; then
        req_row skip "kernel modules" "skipped (--no-driver)"
    elif is_ostree; then
        req_row skip "kernel modules" "immutable system: the distro's hp-wmi is used"
    else
        req_headers || true
        need_tool "make" make make make make make || true
        req_clang || true
        req_dkms || true
    fi
    req_ryzenadj || true
    req_smu || true

    [[ $CHECK_ONLY == 1 ]] && return 0
    local hard=()
    local r
    for r in "${REQ_MISSING[@]}"; do
        case $r in ryzenadj|taskset|curl) ;; *) hard+=("$r") ;; esac
    done
    [[ ${#hard[@]} -eq 0 ]] || die "missing requirements: $(join_by ', ' "${hard[@]}")"
}

# ------------------------------------------------------------------ build ---
build_binaries() {
    if [[ $PREBUILT == 1 ]]; then return; fi
    log "Building OMEN Control $(workspace_version "$SRC_DIR") (release)"
    as_user "cd '$SRC_DIR' && cargo build --release --workspace"
    ok "Build finished"
}

find_binary() {
    local name="$1"
    for p in "$SRC_DIR/$name" "$SRC_DIR/target/release/$name"; do
        [[ -x $p ]] && { echo "$p"; return; }
    done
    die "binary '$name' not found (looked in $SRC_DIR and target/release)"
}

# ---------------------------------------------------------------- install ---
install_files() {
    local bindir="$1"
    log "Installing binaries to $bindir"
    for b in omen-cli omen-daemon omen-ui omen-tray; do
        install -Dm755 "$(find_binary "$b")" "$bindir/$b"
    done
    install -Dm755 "$SRC_DIR/setup.sh" "$bindir/omen-control-setup"
    ln -sfn omen-control-setup "$bindir/omen-fan-setup"   # the name before 3.1

    local unitdir=/etc/systemd/system
    for u in omen-daemon.service omen-control-update.service omen-control-update.timer; do
        sed "s|@BINDIR@|$bindir|g" "$SRC_DIR/packaging/systemd/$u" > "$unitdir/$u"
        chmod 644 "$unitdir/$u"
    done
    # Units from older versions.
    rm -f /usr/lib/systemd/system/omen-daemon.service

    sed "s|@BINDIR@|$bindir|g" "$SRC_DIR/packaging/desktop/omen-control.desktop" > /usr/share/applications/omen-control.desktop
    chmod 644 /usr/share/applications/omen-control.desktop
    rm -f /usr/share/applications/omen-ui.desktop
    install -Dm644 "$SRC_DIR/crates/omen-ui/assets/omen.svg" /usr/share/icons/hicolor/scalable/apps/omen-control.svg 2>/dev/null ||
        install -Dm644 "$SRC_DIR/omen.svg" /usr/share/icons/hicolor/scalable/apps/omen-control.svg 2>/dev/null || true
    refresh_desktop_caches

    install -Dm644 "$SRC_DIR/packaging/modules-load.conf" /etc/modules-load.d/omen-control.conf
    ok "Files installed"
}

# Menus, panels and the task manager cache .desktop files and icons: refresh
# them so a new icon shows without logging out, and move panel/taskbar pins
# from the names before 3.1 to omen-control.desktop.
refresh_desktop_caches() {
    have gtk-update-icon-cache && gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor 2>/dev/null || true
    have update-desktop-database && update-desktop-database -q /usr/share/applications 2>/dev/null || true
    local home u uid f k
    for home in /home/*; do
        [[ -d $home/.config ]] || continue
        u="$(stat -c %U "$home")"
        uid="$(id -u "$u" 2>/dev/null)" || continue
        f="$home/.config/plasma-org.kde.plasma.desktop-appletsrc"
        if [[ -f $f ]]; then
            sed -i -e 's/applications:omen-fan\.desktop/applications:omen-control.desktop/g' \
                -e 's/applications:omen-ui\.desktop/applications:omen-control.desktop/g' "$f"
        fi
        rm -f "$home/.cache/icon-cache.kcache"
        for k in kbuildsycoca6 kbuildsycoca5; do
            have "$k" || continue
            sudo -u "$u" env HOME="$home" XDG_RUNTIME_DIR="/run/user/$uid" "$k" --noincremental >/dev/null 2>&1 || true
            break
        done
    done
}

install_driver() {
    [[ $NO_DRIVER == 1 ]] && { warn "Skipping kernel modules (--no-driver)"; return; }
    if is_ostree; then
        warn "Immutable system (ostree): kernel modules can't be installed into /lib/modules."
        warn "The daemon still works with your distro's hp-wmi; RGB and some features need the modules."
        return
    fi
    local ver; ver="$(workspace_version "$SRC_DIR")"
    local kver; kver="$(uname -r)"

    [[ -d /lib/modules/$kver/build ]] || die "kernel headers for $kver are missing; install them and rerun"

    if have dkms; then
        log "Installing kernel modules with DKMS ($DKMS_NAME $ver)"
        local src="/usr/src/$DKMS_NAME-$ver"
        local v
        for v in $(dkms status 2>/dev/null | awk -F'[/,: ]+' -v n="$DKMS_NAME" '$1==n{print $2}' | sort -u); do
            dkms remove "$DKMS_NAME/$v" --all >/dev/null 2>&1 || true
        done
        rm -rf "$src"
        install -d "$src"
        cp "$SRC_DIR"/driver/{hp-wmi.c,hp-omen-extra.c,Kbuild} "$src/"
        sed "s/@VERSION@/$ver/" "$SRC_DIR/driver/dkms.conf" > "$src/dkms.conf"
        sed -i "s/MODULE_VERSION(\"[^\"]*\")/MODULE_VERSION(\"$ver\")/" "$src/hp-wmi.c"
        dkms add -m "$DKMS_NAME" -v "$ver" >/dev/null || die "dkms add failed"
        if ! dkms install -m "$DKMS_NAME" -v "$ver" -k "$kver" --force; then
            die "DKMS build failed; see /var/lib/dkms/$DKMS_NAME/$ver/build/make.log"
        fi
        ok "Kernel modules installed (rebuilt automatically on kernel updates)"
    else
        warn "DKMS not available; building for the running kernel only ($kver)"
        local tmp; tmp="$(mktemp -d)"
        cp "$SRC_DIR"/driver/{hp-wmi.c,hp-omen-extra.c,Kbuild} "$tmp/"
        sed -i "s/MODULE_VERSION(\"[^\"]*\")/MODULE_VERSION(\"$ver\")/" "$tmp/hp-wmi.c"
        local llvm=()
        clang_kernel && llvm=(LLVM=1)
        make "${llvm[@]}" -C "/lib/modules/$kver/build" M="$tmp" modules >/dev/null
        install -Dm644 "$tmp/hp-wmi.ko" "/lib/modules/$kver/updates/omen-control/hp-wmi.ko"
        install -Dm644 "$tmp/hp-omen-extra.ko" "/lib/modules/$kver/updates/omen-control/hp-omen-extra.ko"
        rm -rf "$tmp"
        depmod -a "$kver"
        warn "Rerun 'sudo omen-control-setup install' after each kernel update."
    fi

    secure_boot_hint
    reload_modules
}

secure_boot_hint() {
    have mokutil || return 0
    mokutil --sb-state 2>/dev/null | grep -qi 'enabled' || return 0
    local key=/var/lib/dkms/mok.pub
    if [[ -f $key ]] && ! mokutil --test-key "$key" 2>/dev/null | grep -qi 'already enrolled'; then
        warn "Secure Boot is on and DKMS's signing key is not enrolled yet."
        if ask "Enroll it now? (you set a one-time password and confirm it at next boot)" y; then
            mokutil --import "$key" && warn "Reboot and choose 'Enroll MOK' in the blue screen to finish."
        fi
    fi
}

reload_modules() {
    log "Loading the new modules"
    modprobe -r hp_omen_extra 2>/dev/null || true
    if modprobe -r hp_wmi 2>/dev/null && modprobe hp_wmi; then
        modprobe hp_omen_extra 2>/dev/null || true
        ok "hp-wmi $(cat /sys/module/hp_wmi/version 2>/dev/null || echo '?') loaded"
    else
        warn "hp-wmi is busy; the new modules load at the next reboot."
    fi
}

setup_group() {
    groupadd -f omen
    local u; u="$(build_user)"
    if [[ $u != root ]] && ! id -nG "$u" | tr ' ' '\n' | grep -qx omen; then
        usermod -aG omen "$u"
        warn "Added $u to the 'omen' group. Log out and back in before using omen-ui/omen-cli."
    fi
}

write_conf() {
    local bindir="$1" mode="$2"
    install -d "$CONF_DIR"
    cat > "$CONF" <<EOF
# Written by OMEN Control setup.sh. Used by 'omen-control-setup update'.
VERSION=$(workspace_version "$SRC_DIR")
SRC_DIR=$SRC_DIR
MODE=$mode
BINDIR=$bindir
EOF
}

cmd_install() {
    need_root
    SRC_DIR="$SCRIPT_DIR"
    [[ -f $SRC_DIR/Cargo.toml ]] || die "run setup.sh from the omen-control folder"
    local bindir=/usr/bin
    is_ostree && bindir=/usr/local/bin
    local mode=release
    [[ -d $SRC_DIR/.git ]] && mode=git
    # A release tarball ships binaries and no sources.
    [[ ! -d $SRC_DIR/crates && -x $SRC_DIR/omen-daemon ]] && PREBUILT=1
    # Keep release files somewhere permanent for later updates/reinstalls.
    if [[ $mode == release && $SRC_DIR != /opt/omen-control ]]; then
        rm -rf /opt/omen-control
        cp -a "$SRC_DIR" /opt/omen-control
        SRC_DIR=/opt/omen-control
    fi

    log "${C_B}OMEN Control $(workspace_version "$SRC_DIR")${C_R} → $(pkg_manager), kernel $(uname -r)"
    if [[ -f $OLD_CONF_DIR/install.conf ]] || { have dkms && dkms status 2>/dev/null | grep -q '^omen-fan-hp-wmi'; }; then
        log "Taking over the omen-fan install (renamed OMEN Control; your settings stay)"
    fi
    remove_old_names
    check_conflicts
    check_requirements
    build_binaries
    systemctl stop omen-daemon.service 2>/dev/null || true
    install_driver
    install_files "$bindir"
    ryzenadj_dropin
    setup_group
    write_conf "$bindir" "$mode"

    systemctl daemon-reload
    systemctl enable --now omen-daemon.service
    ok "omen-daemon running"

    if [[ $AUTO_UPDATE_WAS_ON == 1 ]]; then
        systemctl enable --now omen-control-update.timer
        ok "Weekly auto-update kept on"
    elif ! systemctl is-enabled --quiet omen-control-update.timer 2>/dev/null; then
        if [[ $YES == 0 ]] && ask "Check for updates automatically every week?" n; then
            systemctl enable --now omen-control-update.timer
            ok "Weekly auto-update enabled (omen-control-setup auto-update off to stop)"
        fi
    fi

    echo
    ok "${C_B}Done.${C_R} Open 'OMEN Control' from your app menu, or run: omen-cli status"
    log "Tray icon: turn it on in OMEN Control → About (or run omen-tray)"
    log "New icon not showing in the panel yet? Reopen OMEN Control, and run 'systemctl --user restart plasma-plasmashell' (KDE) or log out and back in."
    [[ $mode == git ]] && log "Update later with: sudo omen-control-setup update"
}

# ----------------------------------------------------------------- update ---
latest_release_tag() {
    curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" |
        grep -m1 '"tag_name"' | cut -d'"' -f4
}

cmd_update() {
    need_root
    load_conf
    local cur="${VERSION:-0}"
    if [[ $MODE == git && -d $SRC_DIR/.git ]]; then
        log "Checking $SRC_DIR for updates"
        local owner; owner="$(stat -c %U "$SRC_DIR")"
        local g=(sudo -u "$owner" -H git -C "$SRC_DIR")
        [[ $owner == root ]] && g=(git -C "$SRC_DIR")
        "${g[@]}" fetch --quiet --tags
        local local_rev remote_rev
        local_rev="$("${g[@]}" rev-parse HEAD)"
        remote_rev="$("${g[@]}" rev-parse '@{u}' 2>/dev/null || echo "$local_rev")"
        if [[ $local_rev == "$remote_rev" && $FORCE == 0 ]]; then
            ok "Already up to date ($cur)"
            return
        fi
        "${g[@]}" pull --ff-only --quiet || die "local changes in $SRC_DIR; commit or stash them, then rerun"
        log "Updated to $("${g[@]}" log -1 --format='%h %s')"
        local again=(install --yes)
        [[ $QUIET == 1 ]] && again+=(--quiet)
        # Run the freshly pulled setup.sh, not this (old) copy.
        SUDO_USER="$owner" exec "$SRC_DIR/setup.sh" "${again[@]}"
    fi

    have curl || pkg_install curl
    local tag; tag="$(latest_release_tag)" || die "could not reach GitHub"
    local latest="${tag#v}"
    if [[ $FORCE == 0 ]] && printf '%s\n%s\n' "$latest" "$cur" | sort -V -C; then
        ok "Already up to date ($cur)"
        return
    fi
    log "Updating $cur → $latest"
    local tmp; tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT
    curl -fsSL -o "$tmp/$TARBALL" "https://github.com/$REPO/releases/download/$tag/$TARBALL"
    tar -xzf "$tmp/$TARBALL" -C "$tmp"
    local again=(install --prebuilt --yes)
    [[ $QUIET == 1 ]] && again+=(--quiet)
    "$tmp/omen-control/setup.sh" "${again[@]}"
}

# -------------------------------------------------------------- uninstall ---
cmd_uninstall() {
    need_root
    local bindir=/usr/bin
    # shellcheck disable=SC1090
    [[ -f $CONF ]] && { source "$CONF"; bindir="${BINDIR:-$bindir}"; }
    ask "Remove OMEN Control (daemon, UI, CLI and kernel modules)?" y || exit 0

    # Hand charging back to the firmware before the limiter disappears.
    [[ -w /sys/devices/platform/hp-wmi/battery_charge_mode ]] &&
        echo auto > /sys/devices/platform/hp-wmi/battery_charge_mode 2>/dev/null || true

    systemctl disable --now omen-control-update.timer omen-daemon.service 2>/dev/null || true
    rm -f /etc/systemd/system/{omen-daemon.service,omen-control-update.service,omen-control-update.timer}
    rm -rf /etc/systemd/system/omen-daemon.service.d
    pkill -x omen-tray 2>/dev/null || true
    rm -f "$bindir"/{omen-cli,omen-daemon,omen-ui,omen-tray,omen-control-setup,omen-fan-setup}
    remove_old_names
    rm -f /home/*/.config/autostart/omen-tray.desktop
    rm -f /usr/share/applications/omen-control.desktop /usr/share/icons/hicolor/scalable/apps/omen-control.svg
    rm -f /etc/modules-load.d/omen-control.conf /run/omen-fand.sock "$STATE_DIR/ryzen.armed"
    if have dkms; then
        local v
        for v in $(dkms status 2>/dev/null | awk -F'[/,: ]+' -v n="$DKMS_NAME" '$1==n{print $2}' | sort -u); do
            dkms remove "$DKMS_NAME/$v" --all >/dev/null 2>&1 || true
            rm -rf "/usr/src/$DKMS_NAME-$v"
        done
    fi
    rm -rf /lib/modules/*/updates/omen-control
    depmod -a || true
    systemctl daemon-reload
    if [[ $PURGE == 1 ]]; then
        rm -rf "$STATE_DIR" "$CONF_DIR"
        groupdel omen 2>/dev/null || true
    else
        rm -f "$CONF"
    fi
    ok "OMEN Control removed. Reboot to go back to the stock hp-wmi driver and CPU settings."
    log "Kept shared tools it may have installed (ryzenadj, ryzen_smu, dkms, Rust); remove them with your package manager if you like."
}

# ----------------------------------------------------------------- status ---
cmd_status() {
    local v; v="$(installed_version)"
    printf '%-18s %s\n' "OMEN Control" "${v:-not installed}"
    [[ -f $CONF ]] && printf '%-18s %s\n' "source" "$(grep -m1 '^SRC_DIR=' "$CONF" | cut -d= -f2) ($(grep -m1 '^MODE=' "$CONF" | cut -d= -f2))"
    printf '%-18s %s\n' "daemon" "$(systemctl is-active omen-daemon.service 2>/dev/null || true)"
    local au; au="$(systemctl is-enabled omen-control-update.timer 2>/dev/null)" || true
    [[ $au == enabled ]] || au=disabled
    printf '%-18s %s\n' "auto-update" "$au"
    printf '%-18s %s\n' "hp-wmi loaded" "$(cat /sys/module/hp_wmi/version 2>/dev/null || echo 'stock/in-tree')"
    have dkms && printf '%-18s %s\n' "dkms" "$(dkms status 2>/dev/null | grep "^$DKMS_NAME" | tr '\n' ' ')"
    local adj; adj="$(find_ryzenadj 2>/dev/null)" || adj="not installed"
    [[ -f $RYZENADJ_DROPIN ]] && adj="$(sed -n 's/^Environment=OMEN_RYZENADJ=//p' "$RYZENADJ_DROPIN") (set for the daemon)"
    printf '%-18s %s\n' "ryzenadj" "$adj"
    local smu="not loaded"
    [[ -d /sys/kernel/ryzen_smu_drv ]] && smu="loaded ($(cat /sys/kernel/ryzen_smu_drv/drv_version 2>/dev/null || echo '?'))"
    modinfo ryzen_smu >/dev/null 2>&1 || [[ -d /sys/kernel/ryzen_smu_drv ]] || smu="not installed"
    printf '%-18s %s\n' "ryzen_smu" "$smu"
}

cmd_check() {
    CHECK_ONLY=1
    if [[ -f $CONF ]]; then
        grep -q '^MODE=release' "$CONF" && PREBUILT=1
        local src; src="$(grep -m1 '^SRC_DIR=' "$CONF" | cut -d= -f2)"
        [[ -n $src && -d $src ]] && SRC_DIR="$src"
    fi
    [[ ! -d $SRC_DIR/crates && -x $SRC_DIR/omen-daemon ]] && PREBUILT=1
    check_requirements
    echo
    if [[ ${#REQ_MISSING[@]} -eq 0 ]]; then
        ok "Everything needed is already installed; setup will use it."
    else
        warn "Missing: $(join_by ', ' "${REQ_MISSING[@]}"). 'sudo ./setup.sh' installs them."
    fi
}

cmd_auto_update() {
    need_root
    case "${ARGS[0]:-}" in
        on) systemctl daemon-reload; systemctl enable --now omen-control-update.timer; ok "Weekly auto-update on" ;;
        off) systemctl disable --now omen-control-update.timer; ok "Auto-update off" ;;
        *) die "usage: omen-control-setup auto-update on|off" ;;
    esac
}

usage() {
    sed -n '2,12p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

# ------------------------------------------------------------------- main ---
for a in "$@"; do
    case "$a" in
        -y|--yes) YES=1 ;;
        -q|--quiet) QUIET=1 ;;
        --no-driver) NO_DRIVER=1 ;;
        --no-ryzenadj) NO_RYZENADJ=1 ;;
        --prebuilt) PREBUILT=1 ;;
        --force) FORCE=1 ;;
        --purge) PURGE=1 ;;
        -h|--help) usage; exit 0 ;;
        -*) die "unknown option $a" ;;
        *) if [[ -z $CMD ]]; then CMD="$a"; else ARGS+=("$a"); fi ;;
    esac
done
CMD="${CMD:-install}"
# Keep flags when re-running under sudo.
[[ $YES == 1 ]] && ARGS+=(--yes)
[[ $QUIET == 1 ]] && ARGS+=(--quiet)
[[ $NO_DRIVER == 1 ]] && ARGS+=(--no-driver)
[[ $NO_RYZENADJ == 1 ]] && ARGS+=(--no-ryzenadj)
[[ $PREBUILT == 1 ]] && ARGS+=(--prebuilt)
[[ $FORCE == 1 ]] && ARGS+=(--force)
[[ $PURGE == 1 ]] && ARGS+=(--purge)

case "$CMD" in
    install) cmd_install ;;
    update) cmd_update ;;
    uninstall|remove) cmd_uninstall ;;
    status) cmd_status ;;
    check|doctor) cmd_check ;;
    auto-update) cmd_auto_update ;;
    help) usage ;;
    *) die "unknown command '$CMD' (install, update, uninstall, status, check, auto-update)" ;;
esac
