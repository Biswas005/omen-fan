# hp-wmi: omen-fan vs OMEN Space, and what 3.0 ships

(omen-fan is now called OMEN Control; version numbers below are the omen-fan
releases where each change landed.)

omen-fan up to 2.x shipped `Driver/hp-wmi.c` (2,935 lines). OMEN Space ships
`driver/hp-wmi.c` (4,476 lines) plus `driver/hp-omen-extra.c`. omen-fan 3.0
ships `driver/hp-wmi.c` built from OMEN Space's driver (v2.8.1, commit
`dd9080c`) with omen-fan's own changes put back on top, and OMEN Space's
`hp-omen-extra.c` unchanged.

## What omen-fan 2.x changed vs mainline

The old driver is mainline `hp-wmi.c` from around Linux 7.0 with these edits:

| Change | Detail |
|---|---|
| OMEN 16-n0xxx support | Board `8A44` added to the Omen thermal-profile list, the "timed" list (EC timer cleared on profile change) and the Victus-S list (Victus-S fan commands). |
| Eco profile = `0x100` | `HP_OMEN_V1_THERMAL_PROFILE_COOL` changed from `0x50` to `0x100`. See [the note below](#about-0x100). |
| cTGP / Dynamic Boost per profile on the Omen path | Performance: cTGP + PPAB on. Balanced: PPAB only. Cool/Eco: both off. Applied with every profile change, and a failure made the whole profile change fail. |
| MUX as strings | `graphics_mode` (read/write `hybrid`, `discrete`, `optimus`) and `graphics_modes` attributes, using WMI GM commands `0x52` (get) and `0x53` (set). |
| Victus-S readback | Victus-S boards read their profile back from the EC instead of the Omen getter. |

Because it was based on an older tree, it also lost boards that mainline 7.0
already had: `8E41` (Omen list), `88F8` (Victus list) and `8A4D`, `8BAB`,
`8BCA`, `8BCD`, `8C76` (Victus-S list). Those laptops lost profile support
with the 2.x driver.

## What OMEN Space's driver has that omen-fan 2.x didn't

- **Builds on more kernels**: version shims for the 6.14 platform-profile API
  and 6.16 MSR helpers, so one source builds on 6.x and 7.x.
- **Many more boards**: 57 Victus-S/modern-Omen entries (vs 8), each with the
  right parameter set: EC readback at `0x95`, at `0x59`, unknown, or none.
  Includes OMEN MAX, Transcend, HyperX OMEN and 2024–2025 Victus models.
- **Second WMI GUID**: uses the OMEN HPC GUID (`1F4C91EB-…`) when present, falls
  back to the standard BIOS GUID on error, and has a list of boards where the
  HPC GUID is broken.
- **Safer fan control**: no 0-RPM latch when leaving manual mode, fallback fan
  limits when the firmware fan table is garbage, boot-hang guards for boards
  whose ACPI aborts on fan probes (878A, 8BCD, 8C75, 8BAC), and a keep-alive
  that refreshes the thermal profile so the firmware's 120 s timer doesn't drop
  CPU power limits.
- **Module parameters**: `force_fan_control_support`, `max_fan_rpm`,
  `disable_pl_default_actualization`.
- **MUX the other way**: `gpu_mux_mode` / `gpu_mux_supported_modes` (WMI
  `0x52` READ/WRITE), only probed when an NVIDIA GPU is present, because the
  query panics some AMD Advantage laptops. Its `graphics_mode` is a different,
  numeric attribute (WMI `0x40`, the same command as tablet mode).
- **New attributes**: `gpu_tgp`, `gpu_ppab` (separate cTGP / Dynamic Boost
  toggles), `chassis_temp` (WMI `0x23` surface sensor), `battery_charge_mode`
  (WMI `0x2B`: auto / inhibit / hold, whitelisted so ship mode and forced
  discharge can't be written).
- **Power limits after Eco**: re-sends default PL1/PL2 (WMI `0x29`) when leaving
  battery Eco on AC, because some firmware keeps the battery clamps.
- **Camera shutter** input device.
- **hp-omen-extra** (separate module): 4-zone / 1-zone keyboard RGB and the
  front lightbar as standard LED multicolor devices, Windows-key lock, and
  restoring colours after suspend.

On an OMEN 16-n0xxx (`8A44`) with OMEN Space's driver, the board takes the
Victus-S path, so "low-power" sends `0x30`, the same code as Balanced: there
is no real Eco mode, only Dynamic Boost switched off.

## What omen-fan 3.0 ships

OMEN Space's driver as the base, plus:

1. `8A44` back on the Omen path (Omen and timed lists), so it gets `cool` with
   the Eco code, exactly as with omen-fan 2.x. It stays in the Victus-S list
   for the fan commands and per-profile cTGP/PPAB, with EC readback at `0x95`
   (the same offset the 2.x driver read).
2. Eco/cool on Omen V1 boards = `0x100` (see below), with the byte the firmware
   receives made explicit in `omen_thermal_profile_set()`.
3. `8A44` forced onto the standard BIOS GUID (`broken_omen_hpc_guid_boards`),
   which is what the 2.x driver always used.
4. The keep-alive doesn't push Victus-S profile codes onto boards that use the
   Omen path, so profile behaviour on `8A44` stays as in 2.x.
5. omen-fan's string `graphics_mode` / `graphics_modes` replace OMEN Space's
   numeric `graphics_mode` (the daemon writes strings). The probe now only runs
   when an NVIDIA GPU is present. OMEN Space's `gpu_mux_mode` stays.
6. Eco is offered as both `cool` and `low-power` on Omen-path boards, so
   power-profiles-daemon's "Power Save" (KDE, GNOME) reaches the same `0x100`
   mode.
7. Credits for both projects in the file header, and `MODULE_VERSION`.

One behaviour differs from 2.x: on the Omen path, a failed cTGP/PPAB write is
now logged instead of failing the whole profile change (OMEN Space's code).
The values per profile are the same.

## About 0x100

`0x100` is 256 in decimal. The WMI "set performance mode" call (`0x1A`) takes
a single byte for the mode, so the firmware receives the low byte: `0x00`
(the code that V0 Omen firmware uses for "default"). On the OMEN 16-n0xxx
(`8A44`) this is the Eco mode that was tested with omen-fan 2.x, so 3.0 keeps
it. The constant stays `0x100` rather than `0x00` on purpose: `0x00` would
clash with `HP_OMEN_V0_THERMAL_PROFILE_DEFAULT` in the EC readback `switch`.

Side effect: in Eco the EC reads back `0x00`, which the driver maps to
"balanced". That only matters when the driver loads (it starts as Balanced
until a profile is set; omen-daemon sets the saved one right away) and on AC
plug/unplug, where the driver simply sends Eco again.

### Comparing 0x100 with 0x50

Mainline Linux and OMEN Space send `0x50` for Eco on V1 boards. If Power Save
seems to behave like Balanced, compare both codes on your laptop:

```sh
sudo tools/eco-test.sh
```

It runs Balanced, Eco with `0x100`, Eco with `0x50` and Performance, and for
each one records the power limits the firmware sets (`ryzenadj -i`), the GPU
power limit, the EC register and the CPU watts, fan speed and temperature under
a 25-second all-core load. The code can also be switched by hand without
rebuilding; select Eco again afterwards:

```sh
echo 0x50 | sudo tee /sys/module/hp_wmi/parameters/omen_eco_code
cat /sys/devices/platform/hp-wmi/thermal_profile_raw   # policy=v1 sent=0x50 ec=0x50
```
