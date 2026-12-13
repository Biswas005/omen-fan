use anyhow::{bail, Context, Result};
use omen_core::{
    CoMode, FanCurve, FanMode, GpuMux, KeyboardLighting, LightingEffect, PowerSource, Request, Response, Rgb,
    RyzenTuning, Snapshot,
};
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const ORANGE: &str = "\x1b[38;5;209m";
const RED: &str = "\x1b[38;5;203m";
const GREEN: &str = "\x1b[38;5;114m";
const GRAY: &str = "\x1b[38;5;245m";

fn banner() {
    println!("{ORANGE}      ◆{RESET}");
    println!("{ORANGE}    ◆◆◆◆◆{RESET}   {BOLD}OMEN{RESET}{DIM} control{RESET}");
    println!("{ORANGE}  ◆◆◆   ◆◆◆{RESET}");
    println!("{ORANGE}    ◆◆◆◆◆{RESET}");
    println!("{ORANGE}      ◆{RESET}");
    println!();
}

fn send(req: Request) -> Result<Response> {
    let mut stream = match UnixStream::connect(omen_core::SOCKET_PATH) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            bail!("{}", omen_core::SOCKET_PERMISSION_HINT.replace("omen-ui", "'omen-cli status'"))
        }
        Err(e) => return Err(e).context("connect to omen-daemon (is omen-daemon.service running?)"),
    };
    let payload = serde_json::to_string(&req)?;
    stream.write_all(payload.as_bytes())?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

fn get_snapshot() -> Result<Snapshot> {
    match send(Request::GetSnapshot)? {
        Response::Snapshot(s) => Ok(s),
        Response::Error { message } => bail!("daemon error: {message}"),
    }
}

fn print_status(snapshot: &Snapshot) {
    let live = &snapshot.live;
    let power = match live.power_source {
        PowerSource::AC => format!("{GREEN}AC{RESET}"),
        PowerSource::Battery => format!("{ORANGE}Battery{RESET}"),
        PowerSource::Unknown => format!("{GRAY}Unknown{RESET}"),
    };
    println!("{BOLD}Active profile{RESET}   {ORANGE}{}{RESET}", snapshot.state.active_profile);
    println!("{BOLD}CPU temp{RESET}         {:.1} °C", live.cpu_temp_c);
    println!("{BOLD}Fan RPM{RESET}          {}", live.rpm);
    println!("{BOLD}Duty{RESET}             {:.0}%", live.duty_pct);
    println!("{BOLD}Power source{RESET}     {power}");
    if let Some(mode) = &live.current_platform_mode {
        println!("{BOLD}Platform mode{RESET}    {mode}");
    }
    if let Some(mode) = &live.graphics_mode {
        println!("{BOLD}Graphics mode{RESET}    {}", mode.label());
    }
    if let Some(v) = live.cpu_freq_mhz {
        println!("{BOLD}CPU freq{RESET}         {v} MHz");
    }
    if let Some(v) = live.cpu_load_pct {
        println!("{BOLD}CPU load{RESET}         {v:.0}%");
    }
    if let Some(v) = live.cpu_power_w {
        println!("{BOLD}CPU power{RESET}        {v:.1} W");
    }
    if let Some(v) = live.gpu_temp_c {
        println!("{BOLD}GPU temp{RESET}         {v:.0} °C");
    }
    if let Some(v) = live.gpu_hotspot_c {
        println!("{BOLD}GPU hotspot{RESET}      {v:.0} °C");
    }
    if let Some(v) = live.gpu_power_w {
        println!("{BOLD}GPU power{RESET}        {v:.0} W");
    }
    if let Some(v) = live.battery_pct {
        println!("{BOLD}Battery{RESET}          {v:.0}%");
    }
    if let Some(v) = live.battery_health_pct {
        println!("{BOLD}Battery health{RESET}   {v:.0}%");
    }
    if let Some(v) = &live.battery_charge_mode {
        println!("{BOLD}Charge mode{RESET}      {v}");
    }
    if let Some(pct) = snapshot.state.system_settings.charge_limit_pct {
        if pct < 100 {
            println!("{BOLD}Charge limit{RESET}     {pct}%");
        }
    }
    if let Some(l) = &snapshot.state.system_settings.keyboard {
        let zones: Vec<String> = l.zones.iter().map(|c| hex(*c)).collect();
        println!("{BOLD}Keyboard RGB{RESET}     {} {} @ {}%", l.effect.label(), zones.join(" "), l.brightness_pct);
    }
    if let Some(v) = live.win_lock {
        println!("{BOLD}Win-key lock{RESET}     {}", if v { "on" } else { "off" });
    }
    if let Some(m) = live.gpu.mode {
        let pending = if live.gpu.reboot_pending { format!(" {ORANGE}(after reboot){RESET}") } else { String::new() };
        println!("{BOLD}GPU mode{RESET}         {}{pending}", m.label());
    }
    print_ryzen(snapshot, false);
    if live.max_fan_active {
        println!("{RED}{BOLD}MAX FAN ACTIVE{RESET}");
    }
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn parse_hex(s: &str) -> Result<Rgb> {
    let h = s.trim_start_matches('#');
    anyhow::ensure!(h.len() == 6, "colour must be RRGGBB, got '{s}'");
    let v = u32::from_str_radix(h, 16).with_context(|| format!("bad colour '{s}'"))?;
    Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn print_ryzen(snapshot: &Snapshot, verbose: bool) {
    let st = &snapshot.live.ryzen;
    let t = &snapshot.state.system_settings.ryzen;
    if !st.available {
        if verbose {
            println!("{BOLD}Ryzen tuning{RESET}     {GRAY}unavailable: {}{RESET}", st.unavailable_reason.as_deref().unwrap_or("?"));
        }
        return;
    }
    if !verbose && !t.is_active() && !st.held_after_crash {
        return;
    }
    let co = match t.co_mode {
        CoMode::Off => "off".to_string(),
        CoMode::AllCore => format!("all-core {}", t.co_all),
        CoMode::PerCore => format!(
            "per-core [{}]",
            t.co_per_core.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ")
        ),
    };
    println!("{BOLD}Curve Optimizer{RESET}  {co}");
    let lim = |v: Option<u32>, unit: &str| v.map(|x| format!("{x} {unit}")).unwrap_or_else(|| "firmware".into());
    if verbose || t.has_limits() {
        println!(
            "{BOLD}Power limits{RESET}     STAPM {} · fast {} · slow {} · Tctl {}",
            lim(t.stapm_w, "W"),
            lim(t.fast_w, "W"),
            lim(t.slow_w, "W"),
            lim(t.tctl_c, "°C")
        );
    }
    for r in &st.results {
        let mark = if r.ok { format!("{GREEN}✔{RESET}") } else { format!("{RED}✖{RESET}") };
        println!("  {mark} {:<18} {}", r.item, r.detail);
    }
    if st.held_after_crash {
        println!("{RED}{BOLD}Tuning on hold:{RESET} the last session ended in a freeze/hard reset. Run `omen-cli ryzen resume` once you're sure it was unrelated.");
    }
}

fn expect_ok(resp: Response) -> Result<Snapshot> {
    match resp {
        Response::Snapshot(s) => Ok(s),
        Response::Error { message } => bail!("daemon error: {message}"),
    }
}

fn parse_co(s: &str) -> Result<i8> {
    let v: i8 = s.parse().with_context(|| format!("'{s}' is not a number"))?;
    anyhow::ensure!((omen_core::CO_MIN..=omen_core::CO_MAX).contains(&v), "Curve Optimizer offset must be {}..{}", omen_core::CO_MIN, omen_core::CO_MAX);
    Ok(v)
}

fn set_tuning(t: RyzenTuning) -> Result<()> {
    let s = expect_ok(send(Request::SetRyzenTuning { tuning: t })?)?;
    print_ryzen(&s, true);
    Ok(())
}

fn rgb_cmd(args: &[String]) -> Result<()> {
    let snapshot = get_snapshot()?;
    let zones = snapshot.state.capabilities.kbd_zones.clone();
    anyhow::ensure!(!zones.is_empty(), "no RGB keyboard detected (is the hp-omen-extra module loaded?)");
    let mut l = snapshot
        .state
        .system_settings
        .keyboard
        .clone()
        .unwrap_or_else(|| KeyboardLighting::omen_red(zones.len()));
    l.zones.resize(zones.len(), *l.zones.last().unwrap_or(&[255, 32, 16]));
    match args.first().map(|s| s.as_str()) {
        None | Some("show") => {
            for (name, c) in zones.iter().zip(&l.zones) {
                println!("{BOLD}{name:<8}{RESET} {}", hex(*c));
            }
            println!("{BOLD}brightness{RESET} {}%", l.brightness_pct);
            println!("{BOLD}effect{RESET}     {} (speed {})", l.effect.label(), l.speed);
            return Ok(());
        }
        Some("set") => {
            let colors: Vec<Rgb> = args[1..].iter().map(|s| parse_hex(s)).collect::<Result<_>>()?;
            anyhow::ensure!(!colors.is_empty(), "usage: omen-cli rgb set <RRGGBB> [RRGGBB …one per zone]");
            for (i, z) in l.zones.iter_mut().enumerate() {
                *z = *colors.get(i).unwrap_or(colors.last().unwrap());
            }
        }
        Some("zone") => {
            let idx: usize = args.get(1).context("usage: omen-cli rgb zone <1-N> <RRGGBB>")?.parse()?;
            anyhow::ensure!((1..=zones.len()).contains(&idx), "zone must be 1..{}", zones.len());
            l.zones[idx - 1] = parse_hex(args.get(2).context("usage: omen-cli rgb zone <1-N> <RRGGBB>")?)?;
        }
        Some("brightness") => {
            l.brightness_pct = args.get(1).context("usage: omen-cli rgb brightness <0-100>")?.parse::<u8>()?.min(100);
        }
        Some("off") => l.brightness_pct = 0,
        Some("effect") => {
            let name = args.get(1).context("usage: omen-cli rgb effect <static|breathing|wave|rainbow|spectrum> [speed 1-10]")?;
            l.effect = match name.as_str() {
                "static" => LightingEffect::Static,
                "breathing" | "breathe" => LightingEffect::Breathing,
                "wave" => LightingEffect::Wave,
                "rainbow" => LightingEffect::RainbowWave,
                "spectrum" | "cycle" => LightingEffect::Spectrum,
                other => bail!("unknown effect '{other}'"),
            };
            if let Some(sp) = args.get(2) {
                l.speed = sp.parse::<u8>().context("speed must be 1-10")?.clamp(1, 10);
            }
            if l.brightness_pct == 0 {
                l.brightness_pct = 100;
            }
        }
        _ => bail!("usage: omen-cli rgb [show|set|zone|brightness|effect|off]"),
    }
    expect_ok(send(Request::SetKeyboardLighting { lighting: l })?)?;
    println!("{GREEN}Keyboard lighting updated{RESET}");
    Ok(())
}

fn ryzen_cmd(args: &[String]) -> Result<()> {
    let snapshot = get_snapshot()?;
    let mut t = snapshot.state.system_settings.ryzen.clone();
    let cores = snapshot.state.capabilities.cpu_cores as usize;
    match (args.first().map(|s| s.as_str()), args.get(1).map(|s| s.as_str())) {
        (None, _) | (Some("status"), _) => print_ryzen(&snapshot, true),
        (Some("resume"), _) => {
            let s = expect_ok(send(Request::ResumeRyzenTuning)?)?;
            println!("{GREEN}Tuning re-enabled{RESET}");
            print_ryzen(&s, true);
        }
        (Some("autotune"), sub) => {
            match sub {
                Some("stop") => {
                    expect_ok(send(Request::StopAutotune)?)?;
                    println!("{GREEN}Auto-tune stopped; previous settings restored{RESET}");
                }
                Some("apply") => {
                    let s = expect_ok(send(Request::ApplyAutotune)?)?;
                    print_ryzen(&s, true);
                }
                Some(preset @ ("quick" | "standard" | "thorough")) => {
                    let secs = omen_core::AUTOTUNE_PRESETS
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(preset))
                        .map(|(_, s)| *s)
                        .unwrap_or(180);
                    expect_ok(send(Request::StartAutotune { secs_per_core: secs })?)?;
                    println!("{GREEN}Auto-tune started ({secs} s per core per value).{RESET} Follow it with: omen-cli ryzen autotune");
                }
                None | Some("status") => {
                    let a = &snapshot.live.autotune;
                    let state = if a.running {
                        match a.testing {
                            Some(v) => format!("running: testing {v} on core {}/{} ({:.0}% of this value)", a.core + 1, a.cores, a.step_progress * 100.0),
                            None => "running: waiting to start the next value".into(),
                        }
                    } else if a.finished {
                        match a.recommended {
                            Some(r) => format!("finished: recommended {r} (omen-cli ryzen autotune apply)"),
                            None => "finished without a usable value".into(),
                        }
                    } else {
                        "not run yet (omen-cli ryzen autotune quick|standard|thorough)".into()
                    };
                    println!("{BOLD}Auto-tune{RESET}        {state}");
                    for l in a.log.iter().rev().take(8).rev() {
                        println!("  {DIM}{l}{RESET}");
                    }
                }
                Some(other) => bail!("unknown autotune command '{other}' (quick, standard, thorough, status, stop, apply)"),
            }
        }
        (Some("co"), Some("off")) => {
            t.co_mode = CoMode::Off;
            set_tuning(t)?;
        }
        (Some("co"), Some("all")) => {
            t.co_all = parse_co(args.get(2).context("usage: omen-cli ryzen co all <-30..0>")?)?;
            t.co_mode = CoMode::AllCore;
            set_tuning(t)?;
        }
        (Some("co"), Some("core")) => {
            let core: usize = args.get(2).context("usage: omen-cli ryzen co core <index> <-30..0>")?.parse()?;
            anyhow::ensure!(core < cores, "core index must be 0..{}", cores.saturating_sub(1));
            let v = parse_co(args.get(3).context("usage: omen-cli ryzen co core <index> <-30..0>")?)?;
            if t.co_mode != CoMode::PerCore {
                // Start from the current all-core value so nothing jumps.
                let base = if t.co_mode == CoMode::AllCore { t.co_all } else { 0 };
                t.co_per_core = vec![base; cores];
            }
            t.co_per_core.resize(cores, 0);
            t.co_per_core[core] = v;
            t.co_mode = CoMode::PerCore;
            set_tuning(t)?;
        }
        (Some("co"), Some("cores")) => {
            let list = args.get(2).context("usage: omen-cli ryzen co cores <v0,v1,…>")?;
            let vals: Vec<i8> = list.split(',').map(|s| parse_co(s.trim())).collect::<Result<_>>()?;
            anyhow::ensure!(vals.len() == cores, "expected {cores} values, got {}", vals.len());
            t.co_per_core = vals;
            t.co_mode = CoMode::PerCore;
            set_tuning(t)?;
        }
        (Some("limits"), Some("reset")) => {
            t.stapm_w = None;
            t.fast_w = None;
            t.slow_w = None;
            t.tctl_c = None;
            set_tuning(t)?;
            println!("{DIM}Firmware limits return at the next power-profile change or reboot.{RESET}");
        }
        (Some("limits"), Some(_)) => {
            for kv in &args[1..] {
                let (k, v) = kv.split_once('=').with_context(|| format!("expected key=value, got '{kv}'"))?;
                let n: u32 = v.parse().with_context(|| format!("'{v}' is not a number"))?;
                match k {
                    "stapm" => t.stapm_w = Some(n),
                    "fast" => t.fast_w = Some(n),
                    "slow" => t.slow_w = Some(n),
                    "tctl" => t.tctl_c = Some(n),
                    _ => bail!("unknown limit '{k}' (stapm, fast, slow, tctl)"),
                }
            }
            set_tuning(t)?;
        }
        _ => bail!("usage: omen-cli ryzen [status|resume|co off|co all <n>|co core <i> <n>|co cores <list>|limits …|limits reset]"),
    }
    Ok(())
}

/// Local checks that don't need the daemon; handy for bug reports.
fn doctor() {
    let read = |p: &str| std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
    let row = |label: &str, v: Option<String>| match v {
        Some(v) => println!("{GREEN}●{RESET} {label:<24} {v}"),
        None => println!("{GRAY}○ {label:<24} -{RESET}"),
    };
    row("Product", read("/sys/class/dmi/id/product_name"));
    row("Board ID", read("/sys/class/dmi/id/board_name"));
    row("BIOS", read("/sys/class/dmi/id/bios_version"));
    row("Kernel", read("/proc/sys/kernel/osrelease"));
    row("hp-wmi version", read("/sys/module/hp_wmi/version").or_else(|| read("/sys/module/hp_wmi/srcversion").map(|v| format!("in-tree ({v})"))));
    row("hp-omen-extra", std::path::Path::new("/sys/module/hp_omen_extra").exists().then(|| "loaded".to_string()));
    row("Platform profile", read("/sys/firmware/acpi/platform_profile"));
    row("Profile choices", read("/sys/firmware/acpi/platform_profile_choices"));
    row("Graphics mode", read("/sys/devices/platform/hp-wmi/graphics_mode"));
    row("Battery charge mode", read("/sys/devices/platform/hp-wmi/battery_charge_mode"));
    row("Win-key lock", read("/sys/devices/platform/hp-omen-extra/win_lock"));
    let leds: Vec<String> = std::fs::read_dir("/sys/class/leds")
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("hp::")).collect())
        .unwrap_or_default();
    row("RGB LEDs", (!leds.is_empty()).then(|| leds.join(" ")));
    row("ryzenadj", daemon_ryzenadj());
    row(
        "ryzen_smu module",
        read("/sys/kernel/ryzen_smu_drv/drv_version").map(|v| format!("loaded ({v})")),
    );
    row("Daemon socket", std::path::Path::new(omen_core::SOCKET_PATH).exists().then(|| omen_core::SOCKET_PATH.to_string()));
}

/// The ryzenadj omen-daemon runs: setup's override first, then the same
/// places the daemon searches.
fn daemon_ryzenadj() -> Option<String> {
    let dropin = "/etc/systemd/system/omen-daemon.service.d/ryzenadj.conf";
    if let Some(p) = std::fs::read_to_string(dropin)
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("Environment=OMEN_RYZENADJ=").map(str::to_string)))
    {
        return Some(format!("{p} (set by setup)"));
    }
    ["/usr/local/sbin/ryzenadj", "/usr/local/bin/ryzenadj", "/usr/sbin/ryzenadj", "/usr/bin/ryzenadj"]
        .iter()
        .find(|p| std::path::Path::new(p).is_file())
        .map(|p| p.to_string())
}

fn print_curve(curve: &FanCurve) {
    println!("{BOLD}{:>8}   {:>6}{RESET}", "temp °C", "duty %");
    for p in &curve.points {
        println!("{:>8.1}   {:>6.0}", p.temp_c, p.duty_pct);
    }
}

fn parse_fan_mode(s: &str) -> Result<FanMode> {
    Ok(match s.to_lowercase().as_str() {
        "auto" => FanMode::Auto,
        "curve" => FanMode::Curve,
        "manual" => FanMode::Manual,
        "max" => FanMode::Max,
        other => bail!("unknown fan mode '{other}' (expected auto|curve|manual|max)"),
    })
}

fn usage() {
    banner();
    println!("{BOLD}Usage:{RESET} omen-cli <command> [args]");
    println!();
    println!("{BOLD}Commands:{RESET}");
    println!("  status                          Show live telemetry and active profile");
    println!("  profile list                    List configured profiles");
    println!("  profile set <name>              Make <name> the active profile");
    println!("  fan mode <profile> <mode>       Set fan mode (auto|curve|manual|max)");
    println!("  fan manual <profile> <pct>      Set manual duty percent (25-100)");
    println!("  fan max <profile> <on|off>      Toggle the max-fan override");
    println!("  curve show <profile>            Print a profile's fan curve");
    println!("  platform <profile> <mode>       Set a profile's platform mode");
    println!("  battery limit <pct>             Stop charging at <pct> (50-100, 100 = off)");
    println!("  cpu boost <on|off>              Toggle CPU turbo boost");
    println!("  kbd backlight <pct>             Set keyboard backlight brightness");
    println!("  brightness <pct>                Set screen brightness");
    println!("  airplane <on|off>               Toggle WiFi + Bluetooth radios");
    println!("  gpu power <watts>               Set the dGPU power limit");
    println!("  rgb [show]                      Show keyboard zone colours");
    println!("  rgb set <RRGGBB> [...]          Set all zones (one colour, or one per zone)");
    println!("  rgb zone <n> <RRGGBB>           Set one zone (1 = left … 4 = WASD)");
    println!("  rgb brightness <pct> | off      Keyboard brightness");
    println!("  rgb effect <name> [speed]       static, breathing, wave, rainbow, spectrum");
    println!("  gpu mode [hybrid|discrete|...]  Show or set the BIOS GPU mode (reboot to apply)");
    println!("  winlock <on|off>                Lock the Windows key");
    println!("  ryzen [status]                  Curve Optimizer and power limits");
    println!("  ryzen co all <-30..0>           All-core Curve Optimizer");
    println!("  ryzen co core <i> <-30..0>      One core (switches to per-core mode)");
    println!("  ryzen co cores <v0,v1,...>      Every core at once");
    println!("  ryzen co off                    Curve Optimizer back to 0");
    println!("  ryzen limits stapm=W fast=W slow=W tctl=C   Set any of the power limits");
    println!("  ryzen limits reset              Stop overriding the firmware limits");
    println!("  ryzen resume                    Re-enable tuning after a crash hold");
    println!("  ryzen autotune [quick|standard|thorough|stop|apply]   Find a stable all-core CO");
    println!("  doctor                          Check drivers and hardware support");
    println!("  version                         Print the version");
}

fn main() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(|s| s.as_str());

    match cmd {
        None | Some("status") => {
            let snapshot = get_snapshot()?;
            print_status(&snapshot);
        }
        Some("profile") => match args.get(1).map(|s| s.as_str()) {
            Some("list") => {
                let snapshot = get_snapshot()?;
                for p in &snapshot.state.profiles {
                    let marker = if p.name == snapshot.state.active_profile { format!("{ORANGE}●{RESET}") } else { format!("{DIM}○{RESET}") };
                    println!("{marker} {} {DIM}({:?}){RESET}", p.name, p.fan_mode);
                }
            }
            Some("set") => {
                let name = args.get(2).context("usage: omen-cli profile set <name>")?;
                match send(Request::SetActiveProfile { name: name.clone() })? {
                    Response::Snapshot(s) => println!("{GREEN}Active profile set to {}{RESET}", s.state.active_profile),
                    Response::Error { message } => bail!("daemon error: {message}"),
                }
            }
            _ => usage(),
        },
        Some("fan") => match args.get(1).map(|s| s.as_str()) {
            Some("mode") => {
                let profile = args.get(2).context("usage: omen-cli fan mode <profile> <mode>")?.clone();
                let mode = parse_fan_mode(args.get(3).context("usage: omen-cli fan mode <profile> <mode>")?)?;
                expect_ok(send(Request::SetFanMode { profile: profile.clone(), mode })?)?;
                println!("{GREEN}{profile}: fan mode set to {mode:?}{RESET}");
            }
            Some("manual") => {
                let profile = args.get(2).context("usage: omen-cli fan manual <profile> <pct>")?.clone();
                let pct: u8 = args.get(3).context("usage: omen-cli fan manual <profile> <pct>")?.parse().context("pct must be a number 25-100")?;
                expect_ok(send(Request::SetManualDuty { profile: profile.clone(), duty_pct: pct })?)?;
                println!("{GREEN}{profile}: manual duty set to {pct}%{RESET}");
            }
            Some("max") => {
                let profile = args.get(2).context("usage: omen-cli fan max <profile> <on|off>")?.clone();
                let enabled = match args.get(3).map(|s| s.as_str()) {
                    Some("on") => true,
                    Some("off") => false,
                    _ => bail!("usage: omen-cli fan max <profile> <on|off>"),
                };
                expect_ok(send(Request::SetMaxFan { profile: profile.clone(), enabled })?)?;
                println!("{GREEN}{profile}: max fan override {}{RESET}", if enabled { "enabled" } else { "disabled" });
            }
            _ => usage(),
        },
        Some("curve") => match args.get(1).map(|s| s.as_str()) {
            Some("show") => {
                let profile_name = args.get(2).context("usage: omen-cli curve show <profile>")?;
                let snapshot = get_snapshot()?;
                let profile = snapshot.state.profile(profile_name).with_context(|| format!("no such profile '{profile_name}'"))?;
                print_curve(&profile.curve);
            }
            _ => usage(),
        },
        Some("platform") => {
            let profile = args.get(1).context("usage: omen-cli platform <profile> <mode>")?.clone();
            let mode = args.get(2).context("usage: omen-cli platform <profile> <mode>")?.clone();
            expect_ok(send(Request::SetPlatformMode { profile: profile.clone(), mode: Some(mode.clone()) })?)?;
            println!("{GREEN}{profile}: platform mode set to {mode}{RESET}");
        }
        Some("battery") => match args.get(1).map(|s| s.as_str()) {
            Some("limit") => {
                let pct: u8 = args.get(2).context("usage: omen-cli battery limit <pct>")?.parse().context("pct must be a number 20-100")?;
                expect_ok(send(Request::SetChargeLimit { pct })?)?;
                println!("{GREEN}Battery charge limit set to {pct}%{RESET}");
            }
            _ => usage(),
        },
        Some("cpu") => match args.get(1).map(|s| s.as_str()) {
            Some("boost") => {
                let enabled = match args.get(2).map(|s| s.as_str()) {
                    Some("on") => true,
                    Some("off") => false,
                    _ => bail!("usage: omen-cli cpu boost <on|off>"),
                };
                expect_ok(send(Request::SetCpuBoost { enabled })?)?;
                println!("{GREEN}CPU boost {}{RESET}", if enabled { "enabled" } else { "disabled" });
            }
            _ => usage(),
        },
        Some("kbd") => match args.get(1).map(|s| s.as_str()) {
            Some("backlight") => {
                let pct: u8 = args.get(2).context("usage: omen-cli kbd backlight <pct>")?.parse().context("pct must be a number 0-100")?;
                expect_ok(send(Request::SetKeyboardBacklight { pct })?)?;
                println!("{GREEN}Keyboard backlight set to {pct}%{RESET}");
            }
            _ => usage(),
        },
        Some("brightness") => {
            let pct: u8 = args.get(1).context("usage: omen-cli brightness <pct>")?.parse().context("pct must be a number 1-100")?;
            expect_ok(send(Request::SetScreenBrightness { pct })?)?;
            println!("{GREEN}Screen brightness set to {pct}%{RESET}");
        }
        Some("airplane") => {
            let enabled = match args.get(1).map(|s| s.as_str()) {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("usage: omen-cli airplane <on|off>"),
            };
            expect_ok(send(Request::SetAirplaneMode { enabled })?)?;
            println!("{GREEN}Airplane mode {}{RESET}", if enabled { "on" } else { "off" });
        }
        Some("rgb") => rgb_cmd(&args[1..])?,
        Some("winlock") => {
            let enabled = match args.get(1).map(|s| s.as_str()) {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("usage: omen-cli winlock <on|off>"),
            };
            expect_ok(send(Request::SetWinLock { enabled })?)?;
            println!("{GREEN}Windows key {}{RESET}", if enabled { "locked" } else { "unlocked" });
        }
        Some("ryzen") => ryzen_cmd(&args[1..])?,
        Some("doctor") => doctor(),
        Some("version") | Some("--version") | Some("-V") => println!("OMEN Control {}", env!("CARGO_PKG_VERSION")),
        Some("help") | Some("--help") | Some("-h") => usage(),
        Some("gpu") if args.get(1).map(|s| s.as_str()) == Some("mode") => {
            let snapshot = get_snapshot()?;
            let g = &snapshot.live.gpu;
            match args.get(2) {
                None => {
                    anyhow::ensure!(g.available, "no BIOS MUX switch found");
                    for m in &g.supported {
                        let mut tags = vec![];
                        if g.boot_mode == Some(*m) {
                            tags.push("running");
                        }
                        if g.mode == Some(*m) && g.reboot_pending {
                            tags.push("after reboot");
                        }
                        println!("  {:<18} {DIM}{}{RESET}", m.key(), tags.join(", "));
                    }
                }
                Some(name) => {
                    let mode = GpuMux::parse(name).with_context(|| format!("unknown mode '{name}' (hybrid, discrete, advanced, integrated)"))?;
                    expect_ok(send(Request::SetGpuMux { mode })?)?;
                    println!("{GREEN}GPU mode set to {}. Reboot to switch.{RESET}", mode.label());
                }
            }
        }
        Some("gpu") => match args.get(1).map(|s| s.as_str()) {
            Some("power") => {
                let watts: u32 = args.get(2).context("usage: omen-cli gpu power <watts>")?.parse().context("watts must be a number")?;
                expect_ok(send(Request::SetGpuPowerLimit { watts })?)?;
                println!("{GREEN}GPU power limit set to {watts} W{RESET}");
            }
            _ => usage(),
        },
        _ => usage(),
    }

    Ok(())
}
