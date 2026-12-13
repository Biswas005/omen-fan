<img src="crates/omen-ui/assets/omen.svg" width="88" align="right" alt="">

# OMEN Control

Fan curves, power profiles, keyboard RGB, battery charge limit and Ryzen
Curve Optimizer for **HP OMEN** (and many Victus) laptops on Linux. A Rust
daemon, desktop app (`omen-ui`) and CLI (`omen-cli`), plus a patched `hp-wmi`
kernel driver installed through DKMS.

Formerly **omen-fan**: renamed in 3.1 so the app and the repo share one name.
Old links and `omen-control-setup` keep working, and installing 3.1 takes over an
omen-fan install with its settings.

[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/Biswas005/omen-control)](https://github.com/Biswas005/omen-control/releases)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20me%20a%20coffee-support-FFDD00?logo=buymeacoffee&logoColor=black)](https://buymeacoffee.com/biswas005)

> **Use at your own risk.** This software writes to firmware (WMI/EC) and can
> undervolt your CPU. It is tested on the machines listed below; other boards
> may behave differently.

## Features

| | |
|---|---|
| **Fans** | Custom curves per profile with hysteresis and ramp limits, manual duty, max fan, BIOS auto. |
| **Power profiles** | Performance / Balanced / Eco through `platform_profile`, with NVIDIA cTGP and Dynamic Boost set per profile by the driver. Auto-switch on battery and back. |
| **Eco mode that is really Eco** | On the OMEN 16-n0xxx, Eco sends HP's `0x100` mode (see [docs](docs/hp-wmi-differences.md#about-0x100)) instead of Balanced with a different name. It's offered as both `cool` and `low-power`, so KDE/GNOME **Power Save** uses it too. |
| **Full boost after Power Save** | power-profiles-daemon turns CPU boost off in Power Save; if it stays off (or the clock stays capped at base) after you switch back, omen-daemon turns it on again within a second. Your own "CPU boost off" setting is left alone. |
| **Keyboard RGB** | 4-zone colours with a live keyboard preview and colour picker, effects (breathing, colour wave, rainbow wave, spectrum) with speed control, lightbar on models that have one. |
| **Windows-key lock** | For games. |
| **Battery charge limit** | Stop charging at 50–100 %. Uses the kernel threshold where it exists, otherwise HP's charge-inhibit mode. |
| **Ryzen tuning** | All-core **or per-core** Curve Optimizer and STAPM / PPT / Tctl limits via `ryzenadj`, re-applied after resume and profile changes, with a crash hold (below). |
| **Curve Optimizer auto-tune** | Stress-tests every core at -5, -10, -15 … then refines, survives freezes (the frozen value is marked unstable after the restart) and recommends your stable value with 2 steps of margin. |
| **Tray icon** | `omen-tray`: switch profiles, max fan, keyboard effect and Win-lock from the panel; turn it on in About. |
| **Graphics switching** | BIOS GPU mode (Hybrid / Discrete, plus Advanced Optimus / Integrated where the BIOS offers them) with reboot-pending tracking, dGPU power state, connected displays and a copyable PRIME launch option. |
| **Monitoring** | CPU temp, load, clocks, package power; GPU temp, hotspot, power; battery level and health. |
| **One-command install and updates** | `setup.sh` installs everything, DKMS rebuilds the driver on kernel updates, optional weekly auto-update. |

### Crash-safe undervolting

Before any Curve Optimizer value or power limit is applied, the daemon writes
a marker that only a clean stop, reboot or shutdown removes. If the laptop
freezes or hard-resets with tuning active, the next boot starts **without**
the tuning and the app shows *Tuning on hold* until you re-enable it. A bad
value can't trap you in a crash loop.

## Tested on

| Laptop | Board | CPU / GPU | Status |
|---|---|---|---|
| OMEN 16-n0xxx (16-n0123ax) | 8A44 | Ryzen 7 6800H / RTX 3070 Ti | Daily driver, everything |
| OMEN 16-c0xxx, OMEN 15-dc1xxx, some Victus | various | | Fans (from omen-fan 1.x/2.x reports) |

The driver knows ~110 OMEN and Victus boards (from mainline and OMEN Space).
If yours works or doesn't, please open an issue with the output of
`omen-cli doctor`.

## Install

```sh
git clone https://github.com/Biswas005/omen-control.git
cd omen-control
sudo ./setup.sh
```

`setup.sh` detects your distro (Arch/CachyOS, Debian/Ubuntu, Fedora,
openSUSE) and first checks every requirement: what you already have is used
as it is, and only what's missing gets installed.

| Requirement | Used for | If missing |
|---|---|---|
| Rust ≥ 1.85, C compiler | building from git | rustup, `base-devel` / `build-essential` |
| kernel headers, make, dkms | the hp-wmi / hp-omen-extra modules | your kernel's headers package, `dkms` |
| clang + lld | modules on Clang-built kernels (CachyOS) | `clang lld llvm` |
| `ryzenadj` (AMD) | Curve Optimizer, power limits | distro package → AUR (`ryzenadj`, `ryzenadj-git`) → built from source into `/usr/local/bin` |
| `ryzen_smu` module (AMD) | lets ryzenadj reach the SMU without `iomem=relaxed` | only if ryzenadj can't reach the SMU: AUR `ryzen_smu-dkms-git`, or DKMS from github.com/amkillam/ryzen_smu |
| taskset, curl | CO auto-tune, updates | `util-linux`, `curl` |

To see the list without installing anything, run `./setup.sh check`. A
`ryzenadj` you built yourself in your home folder is copied to `/usr/local/bin`
so the root daemon never runs a file a normal user can change.

Then it:

- builds the daemon, UI and CLI;
- installs the kernel modules with DKMS, using Clang automatically on
  Clang-built kernels such as CachyOS, and offers to enroll the DKMS key if
  Secure Boot is on;
- offers to disable OMEN Space's daemon and driver, which would fight over the
  same hardware;
- creates an `omen` group (members can use the app without sudo) and adds you;
- enables `omen-daemon.service` and asks about weekly auto-updates.

Log out and back in once afterwards so the `omen` group applies.

Without git: download `omen-control-x86_64-unknown-linux-gnu.tar.gz` from
[Releases](https://github.com/Biswas005/omen-control/releases), extract it, and
run `sudo ./setup.sh` inside the folder (no Rust needed). Every push to
`main` refreshes the **nightly** pre-release; a new version number in
`Cargo.toml` publishes a regular release.

### Update, auto-update, uninstall

```sh
sudo omen-control-setup update             # git pull + rebuild, or latest release
sudo omen-control-setup auto-update on     # weekly check (systemd timer); "off" to stop
omen-control-setup status                  # versions, daemon, DKMS, timer, ryzenadj
omen-control-setup check                   # requirements: found (used) or missing
sudo omen-control-setup uninstall          # add --purge to delete settings too
```

Every command accepts `--yes` for no questions.

## Usage

Open **OMEN Control** from your app menu: Dashboard, Fans, Power,
Lighting, Graphics, CPU Tuning and About.

```sh
omen-cli status
omen-cli profile set Performance
omen-cli fan mode Balanced curve
omen-cli rgb set ff2010                       # all zones
omen-cli rgb set ff0000 00ff00 0000ff ffffff  # left, center, right, WASD
omen-cli rgb brightness 60
omen-cli rgb effect wave 6                    # static, breathing, wave, rainbow, spectrum
omen-cli gpu mode discrete                    # reboot to switch
omen-cli winlock on
omen-cli battery limit 80
omen-cli ryzen co all -15
omen-cli ryzen co core 3 -20                  # switches to per-core mode
omen-cli ryzen co cores -20,-15,-25,-20,-10,-20,-25,-15
omen-cli ryzen limits stapm=45 fast=60 slow=54 tctl=95
omen-cli ryzen limits reset
omen-cli ryzen resume                         # after a crash hold
omen-cli ryzen autotune standard              # find a stable all-core CO (quick|standard|thorough)
omen-cli ryzen autotune apply                 # use its recommendation
omen-cli doctor                               # what's loaded, for bug reports
```

### Finding your Curve Optimizer values

The easy way: **CPU Tuning → Auto-tune** (or `omen-cli ryzen autotune
standard`). It tests -5, -10, -15 … on every core with stop-start load, then
two steps between the last pass and the first failure. If the laptop freezes,
restart it: the frozen value is recorded as unstable and the run continues
90 seconds after login. At the end it suggests the most negative stable value
plus 2 steps of margin; nothing is kept until you press **Apply**.

By hand: every core has its own limit, so per-core values beat a single all-core one.
Undervolt crashes happen mostly when one core boosts high under light,
stop-start load, not under full load. `tools/co-test.sh` tests exactly that
(needs `stress-ng`):

```sh
sudo tools/co-test.sh all -15        # one all-core value, ~5 min per core
sudo tools/co-test.sh core 3 -20     # one core, 10 min
```

Results are in `/var/log/co_test.log`. Start around -15, go 5 more negative
while it passes, back off when it fails, then refine in steps of 1–2. Keep
2–3 steps of margin from the last passing value for daily use.

### Battery charge limit

If your battery has `charge_control_end_threshold`, the firmware enforces the
limit even when the laptop is off. Most OMENs don't; then omen-daemon uses
HP's charge-inhibit mode: charging stops at the limit and resumes 3 % below
it. That works only while Linux is running, so the battery can charge to 100 %
while the laptop is off or in another OS. 100 % turns the limit off.

## Troubleshooting

- **`omen-cli doctor`** lists the driver version, loaded modules, profile
  choices, RGB LEDs, the ryzenadj the daemon uses and the ryzen_smu module.
- **DKMS build failed:** see `/var/lib/dkms/omen-control-hp-wmi/<version>/build/make.log`.
  Missing headers are the usual cause (`linux-cachyos-headers` on CachyOS).
- **Modules don't load with Secure Boot:** enroll DKMS's key with
  `sudo mokutil --import /var/lib/dkms/mok.pub` and reboot.
- **Ryzen tuning unavailable:** run `sudo omen-control-setup check`. It shows
  whether ryzenadj is found and whether it reaches the SMU; `sudo
  omen-control-setup install` adds ryzenadj or the `ryzen_smu` module if needed.
- **Permission denied in the app:** log out and back in (the `omen` group).

## How it fits together

```
omen-ui   ┐                                     ┌─ platform_profile: power modes
omen-cli  ├─ /run/omen-fand.sock ─ omen-daemon ─┼─ hp-wmi: fans, Eco/profiles, MUX, charge mode
omen-tray ┘                                     ├─ hp-omen-extra: RGB, lightbar, Win-lock
                                                └─ ryzenadj: Curve Optimizer, power limits
```

Settings live in `/var/lib/omen-fand/state.db`.

## Credits

- **Albert Sebastian ([alou-S](https://github.com/alou-S/omen-fan))** wrote the
  original omen-fan, which this project is a fork and Rust rewrite of.
- **Linux `hp-wmi` maintainers and contributors** (Matthew Garrett, Anssi
  Hannula and many others) for the driver this all builds on.
- **[TUXOV](https://github.com/TUXOV/hp-wmi-fan-and-backlight-control)** for the
  manual fan control and keyboard backlight work in hp-wmi.
- **Yunus Emre YILMAZ ([OMEN Space](https://github.com/yunusemreyl/omen-space))**:
  the `hp-wmi.c` here (since omen-fan 3.0) is based on OMEN Space's driver (board support,
  kernel compatibility, fan safety, charge mode), and `hp-omen-extra.c` is
  theirs unchanged. See [docs/hp-wmi-differences.md](docs/hp-wmi-differences.md)
  for exactly what comes from where.
- **[FlyGoat/RyzenAdj](https://github.com/FlyGoat/RyzenAdj)** for Ryzen SMU access.

This project's own additions (OMEN 16-n0xxx support, the `0x100` Eco mode,
string MUX interface and the per-profile cTGP/PPAB on the Omen path, first
published in May 2026) are free to reuse under the licenses below. Please
keep the credit lines when you do.

## License

The daemon, UI and CLI are **GPL-3.0** (like the original omen-fan). The
kernel modules in `driver/` are **GPL-2.0-or-later**, like Linux.

## Support

If OMEN Control saves your fans or your battery, you can
[buy me a coffee](https://buymeacoffee.com/biswas005). Bug reports
with `omen-cli doctor` output help just as much.
