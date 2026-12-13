//! AMD Ryzen mobile tuning through `ryzenadj`: Curve Optimizer (all-core or
//! per-core) and STAPM / PPT fast / PPT slow / Tctl limits.
//!
//! Crash safety: before any non-default tuning is applied the daemon writes
//! `ARMED` (fsync'd). The systemd unit removes it in `ExecStopPost`, which
//! runs on every clean stop, reboot and shutdown. If the file is still there
//! when the daemon starts, the previous session ended in a freeze or hard
//! reset with tuning active, so the tuning is held (not applied) until the
//! user re-enables it.
//!
//! The SMU forgets these values on suspend, so the daemon re-applies them
//! after resume (`ResumeDetector`) and after every power-profile change
//! (the firmware rewrites the power limits when the profile changes).

use anyhow::{bail, Context, Result};
use omen_core::{CoMode, RyzenStatus, RyzenTuning, TuneResult, CO_MAX, CO_MIN};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

pub const ARMED: &str = "/var/lib/omen-fand/ryzen.armed";

/// 20-bit two's-complement field the SMU expects for a CO offset.
pub fn co_field(offset: i8) -> u32 {
    (offset as i32 as u32) & 0xF_FFFF
}

/// `--set-coper` argument: core index in bits 20+, offset in the low 20 bits.
pub fn co_per_core_arg(core: u32, offset: i8) -> u32 {
    (core << 20) | co_field(offset)
}

fn find_ryzenadj() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("OMEN_RYZENADJ") {
        return Some(PathBuf::from(p));
    }
    let from_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join("ryzenadj")).collect::<Vec<_>>())
        .unwrap_or_default();
    // Same order as setup.sh and systemd's PATH: a local build wins.
    ["/usr/local/sbin/ryzenadj", "/usr/local/bin/ryzenadj", "/usr/sbin/ryzenadj", "/usr/bin/ryzenadj"]
        .iter()
        .map(PathBuf::from)
        .chain(from_path)
        .find(|p| p.is_file())
}

/// The most useful line of a failed ryzenadj run, plus what fixes it.
fn smu_error(text: &str) -> String {
    let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines()
        .find(|l| l.contains("not writeable") || l.contains("secure boot"))
        .or_else(|| lines().find(|l| l.contains("Unable to init")))
        .or_else(|| lines().next())
        .unwrap_or("no output");
    if Path::new("/sys/kernel/ryzen_smu_drv").exists() {
        line.to_string()
    } else {
        format!("{line}. The ryzen_smu kernel module fixes this: sudo omen-control-setup install sets it up")
    }
}

fn is_amd() -> bool {
    // Debug builds only: lets the auto-tune be exercised on non-AMD test machines.
    if cfg!(debug_assertions) && std::env::var_os("OMEN_TEST_AMD").is_some() {
        return true;
    }
    fs::read_to_string("/proc/cpuinfo")
        .map(|s| s.lines().any(|l| l.starts_with("vendor_id") && l.contains("AuthenticAMD")))
        .unwrap_or(false)
}

/// Number of physical cores (unique package/core id pairs).
pub fn physical_cores() -> u8 {
    let mut set = BTreeSet::new();
    if let Ok(dir) = fs::read_dir("/sys/devices/system/cpu") {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !(name.starts_with("cpu") && name[3..].chars().all(|c| c.is_ascii_digit()) && name.len() > 3) {
                continue;
            }
            let topo = e.path().join("topology");
            let core = fs::read_to_string(topo.join("core_id")).unwrap_or_default();
            let pkg = fs::read_to_string(topo.join("physical_package_id")).unwrap_or_default();
            if !core.trim().is_empty() {
                set.insert((pkg.trim().to_string(), core.trim().to_string()));
            }
        }
    }
    set.len().min(64) as u8
}

/// First logical CPU of each physical core, ordered like the SMU's core
/// numbers (by package, then core id).
pub fn core_cpus() -> Vec<u32> {
    let mut seen: Vec<((u32, u32), u32)> = Vec::new();
    if let Ok(dir) = fs::read_dir("/sys/devices/system/cpu") {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(n) = name.strip_prefix("cpu").and_then(|n| n.parse::<u32>().ok()) else { continue };
            let topo = e.path().join("topology");
            let read = |f: &str| fs::read_to_string(topo.join(f)).ok().and_then(|s| s.trim().parse::<u32>().ok());
            let (Some(core), pkg) = (read("core_id"), read("physical_package_id").unwrap_or(0)) else { continue };
            match seen.iter_mut().find(|(k, _)| *k == (pkg, core)) {
                Some((_, cpu)) => *cpu = (*cpu).min(n),
                None => seen.push(((pkg, core), n)),
            }
        }
    }
    seen.sort();
    seen.into_iter().map(|(_, cpu)| cpu).collect()
}

pub fn clamp_tuning(t: &mut RyzenTuning, cores: u8) {
    t.co_all = t.co_all.clamp(CO_MIN, CO_MAX);
    t.co_per_core.resize(cores as usize, 0);
    for v in &mut t.co_per_core {
        *v = (*v).clamp(CO_MIN, CO_MAX);
    }
    // Ranges a 35-45 W H-series laptop can sensibly use.
    for w in [&mut t.stapm_w, &mut t.fast_w, &mut t.slow_w].into_iter().flatten() {
        *w = (*w).clamp(5, 120);
    }
    if let Some(c) = &mut t.tctl_c {
        *c = (*c).clamp(60, 100);
    }
}

/// Tells when the machine has been suspended since the last check:
/// /proc/uptime counts suspended time, `Instant` (CLOCK_MONOTONIC) doesn't.
pub struct ResumeDetector {
    start: Instant,
    last_gap: Option<f64>,
}

impl ResumeDetector {
    pub fn new() -> Self {
        Self { start: Instant::now(), last_gap: None }
    }

    pub fn resumed(&mut self) -> bool {
        let Some(up) = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        else {
            return false;
        };
        let gap = up - self.start.elapsed().as_secs_f64();
        let jumped = self.last_gap.map(|g| gap - g > 3.0).unwrap_or(false);
        self.last_gap = Some(gap);
        jumped
    }
}

/// One line of ryzenadj output, e.g. "Successfully set stapm_limit to 54000"
/// or "set_coall is rejected by SMU".
#[derive(Debug, PartialEq)]
pub struct AdjLine {
    pub key: String,
    pub ok: bool,
    pub reason: String,
}

pub fn parse_output(text: &str) -> Vec<AdjLine> {
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Successfully set ").or_else(|| line.strip_prefix("Sucessfully set ")) {
            let key = rest.split_whitespace().next().unwrap_or_default();
            out.push(AdjLine { key: key.into(), ok: true, reason: String::new() });
        } else if let Some((name, why)) = line.split_once(" is ") {
            let key = name.trim().trim_start_matches("set_");
            if key.contains(' ') || key.is_empty() {
                continue;
            }
            let reason = if why.contains("rejected") {
                "refused by the CPU firmware (SMU)"
            } else if why.contains("not supported") {
                "not supported on this CPU"
            } else {
                why
            };
            out.push(AdjLine { key: key.into(), ok: false, reason: reason.into() });
        }
    }
    out
}

fn item_name(key: &str) -> &'static str {
    match key {
        "stapm_limit" => "STAPM limit",
        "fast_limit" => "PPT fast limit",
        "slow_limit" => "PPT slow limit",
        "tctl_temp" => "Temperature limit",
        k if k.starts_with("co") => "Curve Optimizer",
        _ => "Setting",
    }
}

pub struct Ryzen {
    bin: Option<PathBuf>,
    pub cores: u8,
    pub status: RyzenStatus,
    /// A non-zero Curve Optimizer value is active in this boot.
    co_applied: bool,
}

impl Ryzen {
    pub fn detect() -> Self {
        let cores = physical_cores();
        let bin = find_ryzenadj();
        let unavailable_reason = if !is_amd() {
            Some("not an AMD CPU".to_string())
        } else if bin.is_none() {
            Some("ryzenadj is not installed (setup.sh installs it)".to_string())
        } else {
            None
        };
        let held_after_crash = Path::new(ARMED).exists();
        Self {
            bin: if unavailable_reason.is_none() { bin } else { None },
            cores,
            status: RyzenStatus {
                available: unavailable_reason.is_none(),
                unavailable_reason,
                applied: false,
                held_after_crash,
                last_error: None,
                results: Vec::new(),
                co_supported: None,
            },
            co_applied: false,
        }
    }

    /// Run ryzenadj and return its per-setting results. Errors only when
    /// ryzenadj itself can't run or reports nothing we understand.
    fn run(&self, args: &[String]) -> Result<Vec<AdjLine>> {
        let bin = self.bin.as_ref().context("ryzenadj not available")?;
        let out = Command::new(bin).args(args).output().context("run ryzenadj")?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        tracing::info!("ryzenadj {}: {}", args.join(" "), text.trim().replace('\n', " | "));
        let lines = parse_output(&text);
        if lines.is_empty() && !out.status.success() {
            bail!("ryzenadj couldn't reach the SMU: {}", smu_error(&text));
        }
        Ok(lines)
    }

    fn arm(&self) -> Result<()> {
        let path = Path::new(ARMED);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut f = fs::File::create(path)?;
        f.write_all(b"ryzen tuning active; removed by omen-daemon.service ExecStopPost\n")?;
        f.sync_all()?;
        if let Some(dir) = path.parent() {
            fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }

    fn disarm() {
        let _ = fs::remove_file(ARMED);
    }

    /// Apply `t`, unless held after a crash. `user_change` is true when the
    /// user just changed the settings (then turning CO off writes 0 back).
    pub fn apply(&mut self, t: &RyzenTuning, user_change: bool) -> Result<()> {
        if !self.status.available || self.status.held_after_crash {
            return Ok(());
        }
        if t.is_active() {
            self.arm()?;
        }
        let mut results: Vec<TuneResult> = Vec::new();
        let mut fatal: Option<String> = None;

        // 1. Power limits (one call; each line reports its own result).
        let mut args: Vec<String> = Vec::new();
        let mut wanted: Vec<(&str, String)> = Vec::new();
        for (flag, key, w) in [
            ("--stapm-limit", "stapm_limit", t.stapm_w),
            ("--fast-limit", "fast_limit", t.fast_w),
            ("--slow-limit", "slow_limit", t.slow_w),
        ] {
            if let Some(w) = w {
                args.push(format!("{flag}={}", w * 1000));
                wanted.push((key, format!("{w} W")));
            }
        }
        if let Some(c) = t.tctl_c {
            args.push(format!("--tctl-temp={c}"));
            wanted.push(("tctl_temp", format!("{c} °C")));
        }
        if !args.is_empty() {
            match self.run(&args) {
                Ok(lines) => {
                    for (key, value) in wanted {
                        let line = lines.iter().find(|l| l.key == key);
                        results.push(TuneResult {
                            item: item_name(key).into(),
                            ok: line.is_some_and(|l| l.ok),
                            detail: match line {
                                Some(l) if l.ok => value,
                                Some(l) => l.reason.clone(),
                                None => "no answer from ryzenadj".into(),
                            },
                        });
                    }
                }
                Err(e) => fatal = Some(format!("{e:#}")),
            }
        }

        // 2. Curve Optimizer (separate call so a refusal can't hide the limits).
        let co_args: Vec<String> = match t.co_mode {
            CoMode::AllCore => vec![format!("--set-coall={}", co_field(t.co_all))],
            CoMode::PerCore => {
                let mut a = vec![format!("--set-coall={}", co_field(0))];
                a.extend(t.co_per_core.iter().enumerate().map(|(c, v)| format!("--set-coper={}", co_per_core_arg(c as u32, *v))));
                a
            }
            // Only write 0 back if we changed it this boot.
            CoMode::Off if user_change && self.co_applied => vec![format!("--set-coall={}", co_field(0))],
            CoMode::Off => vec![],
        };
        if fatal.is_none() && !co_args.is_empty() {
            match self.run(&co_args) {
                Ok(lines) => {
                    let co: Vec<&AdjLine> = lines.iter().filter(|l| l.key.starts_with("co")).collect();
                    let ok = !co.is_empty() && co.iter().all(|l| l.ok);
                    self.co_applied = ok && t.has_co();
                    self.status.co_supported = Some(ok || co.iter().any(|l| l.ok));
                    let detail = if ok {
                        match t.co_mode {
                            CoMode::AllCore => format!("{} on all cores", t.co_all),
                            CoMode::PerCore => "per-core offsets set".into(),
                            CoMode::Off => "back to 0 (stock)".into(),
                        }
                    } else {
                        let why = co.iter().find(|l| !l.ok).map(|l| l.reason.as_str()).unwrap_or("no answer from ryzenadj");
                        if t.co_mode == CoMode::Off {
                            format!("couldn't reset to 0 ({why}); reboot to return to stock")
                        } else {
                            why.to_string()
                        }
                    };
                    results.push(TuneResult { item: "Curve Optimizer".into(), ok, detail });
                }
                Err(e) => fatal = Some(format!("{e:#}")),
            }
        }

        if !t.is_active() && fatal.is_none() {
            Self::disarm();
        }
        let failed: Vec<String> = results.iter().filter(|r| !r.ok).map(|r| format!("{}: {}", r.item, r.detail)).collect();
        self.status.applied = fatal.is_none() && failed.is_empty() && t.is_active();
        self.status.last_error = fatal.clone().or_else(|| (!failed.is_empty()).then(|| failed.join("; ")));
        self.status.results = results;
        match fatal {
            Some(e) => bail!(e),
            None => Ok(()),
        }
    }

    /// Clear the crash hold without applying anything (auto-tune expects crashes).
    pub fn clear_hold(&mut self) {
        Self::disarm();
        self.status.held_after_crash = false;
    }

    /// Whether the last apply's Curve Optimizer write was accepted.
    pub fn co_accepted(&self) -> bool {
        self.status.results.iter().filter(|r| r.item == "Curve Optimizer").all(|r| r.ok)
    }

    /// User confirmed the system is fine: clear the hold and apply again.
    pub fn resume_after_crash(&mut self, t: &RyzenTuning) -> Result<()> {
        Self::disarm();
        self.status.held_after_crash = false;
        self.apply(t, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn co_encoding_matches_smu_format() {
        assert_eq!(co_field(0), 0);
        assert_eq!(co_field(-15), 0xFFFF1);
        assert_eq!(co_field(-30), 0xFFFE2);
        assert_eq!(co_per_core_arg(3, -20), (3 << 20) | 0xFFFEC);
        assert_eq!(co_per_core_arg(0, 0), 0);
    }

    #[test]
    fn smu_error_picks_the_useful_line() {
        let out = "pcilib: sysfs_write: write failed: Operation not permitted\nPCI Bus is not writeable, check secure boot\nUnable to init ryzenadj\n";
        assert!(smu_error(out).starts_with("PCI Bus is not writeable, check secure boot"));
        assert!(smu_error("Unable to init ryzenadj\n").starts_with("Unable to init ryzenadj"));
        assert!(smu_error("").starts_with("no output"));
    }

    #[test]
    fn parses_ryzenadj_output() {
        let text = "detected compatible ryzen_smu kernel module\nSuccessfully set stapm_limit to 54000\n\
                    Successfully set tctl_temp to 100\nset_coall is rejected by SMU\n\
                    set_coper is not supported on this family\n";
        let lines = parse_output(text);
        assert_eq!(lines.len(), 4);
        assert!(lines[0].ok && lines[0].key == "stapm_limit");
        assert!(!lines[2].ok && lines[2].key == "coall" && lines[2].reason.contains("refused"));
        assert!(!lines[3].ok && lines[3].reason.contains("not supported"));
    }

    #[test]
    fn clamp_keeps_values_safe() {
        let mut t = RyzenTuning {
            co_all: -60,
            co_per_core: vec![-40, 5],
            stapm_w: Some(500),
            tctl_c: Some(20),
            ..Default::default()
        };
        clamp_tuning(&mut t, 4);
        assert_eq!(t.co_all, -30);
        assert_eq!(t.co_per_core, vec![-30, 0, 0, 0]);
        assert_eq!(t.stapm_w, Some(120));
        assert_eq!(t.tctl_c, Some(60));
    }
}
