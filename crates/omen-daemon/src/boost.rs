//! Keeps CPU boost from staying off after Power Saver.
//!
//! power-profiles-daemon turns per-core boost off in Power Saver (amd-pstate
//! `policyN/boost` = 0, EPP "power") and back on in Balanced and Performance.
//! On some systems the way back leaves boost off, or boost on but
//! `scaling_max_freq` still capped at the base clock, so the CPU sits at its
//! base clock (~3.2 GHz on a 6800H) in Performance. On every profile change and
//! slow tick this puts both back, outside Power Saver only. It never touches the
//! global boost switch (the user's "CPU boost off"), a core that is still in
//! Power Saver's "power" EPP, or a frequency cap other than the base clock that
//! boost-off leaves behind.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use tracing::{info, warn};

/// Platform profiles that mean "Power Saver" / Eco.
const ECO_PROFILES: [&str; 3] = ["low-power", "cool", "quiet"];

/// One cpufreq policy as read from sysfs (frequencies in kHz).
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub boost: Option<bool>,
    pub epp: Option<String>,
    pub cpuinfo_max: u64,
    pub scaling_max: u64,
    /// Base clock: seen while boost was off, or ACPI CPPC nominal_freq.
    pub nominal: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Turn per-core boost back on (then read the policy again).
    EnableBoost,
    /// Raise scaling_max_freq to this value.
    RaiseCap(u64),
}

/// What to fix for one policy. `boost_was_flipped` is true when this pass
/// just turned boost back on, which proves a base-clock cap came from it.
pub fn plan(eco_profile: bool, p: &Policy, boost_was_flipped: bool) -> Option<Step> {
    if eco_profile || p.epp.as_deref() == Some("power") {
        return None; // Power Saver: boost off is intended
    }
    if p.boost == Some(false) {
        return Some(Step::EnableBoost);
    }
    if p.boost != Some(true) || p.scaling_max >= p.cpuinfo_max {
        return None;
    }
    // Capped below the boost maximum: only undo the cap boost-off leaves
    // behind (the base clock), never a limit someone chose.
    let at_base = p.nominal.is_some_and(|n| p.scaling_max.abs_diff(n) <= 1000);
    (boost_was_flipped || at_base).then_some(Step::RaiseCap(p.cpuinfo_max))
}

pub struct BoostGuard {
    root: PathBuf,
    nominal: HashMap<String, u64>,
    last_profile: Option<String>,
}

impl BoostGuard {
    pub fn new() -> Self {
        Self::with_root(PathBuf::from("/sys/devices/system/cpu"))
    }

    fn with_root(root: PathBuf) -> Self {
        Self { root, nominal: HashMap::new(), last_profile: None }
    }

    /// True when the platform profile changed since the last call.
    pub fn profile_changed(&mut self, profile: Option<&str>) -> bool {
        let changed = self.last_profile.as_deref() != profile;
        if changed {
            self.last_profile = profile.map(str::to_string);
        }
        changed
    }

    /// Check every policy and fix what Power Saver left behind.
    pub fn check(&mut self, profile: Option<&str>) {
        let cpufreq = self.root.join("cpufreq");
        // Global boost off is a deliberate choice (omen-fan's "CPU boost").
        if read(&cpufreq.join("boost")).as_deref() == Some("0") {
            return;
        }
        let eco = profile.is_some_and(|p| ECO_PROFILES.contains(&p));
        let Ok(entries) = fs::read_dir(&cpufreq) else { return };
        let (mut boosted, mut raised) = (0, Vec::new());
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("policy") {
                continue;
            }
            let dir = entry.path();
            let Some(mut p) = self.read_policy(&name, &dir) else { continue };
            let mut flipped = false;
            if plan(eco, &p, false) == Some(Step::EnableBoost) {
                match fs::write(dir.join("boost"), "1") {
                    Ok(()) => {
                        boosted += 1;
                        flipped = true;
                        match self.read_policy(&name, &dir) {
                            Some(again) => p = again,
                            None => continue,
                        }
                    }
                    Err(err) => {
                        warn!("could not turn boost back on for {name}: {err}");
                        continue;
                    }
                }
            }
            if let Some(Step::RaiseCap(max)) = plan(eco, &p, flipped) {
                match fs::write(dir.join("scaling_max_freq"), max.to_string()) {
                    Ok(()) => raised.push((p.scaling_max, max)),
                    Err(err) => warn!("could not raise the frequency cap for {name}: {err}"),
                }
            }
        }
        if boosted > 0 {
            info!("CPU boost was still off outside Power Saver; turned it back on for {boosted} cores");
        }
        if let Some((from, to)) = raised.first() {
            info!(
                "CPU frequency cap was stuck at {} MHz; raised it to {} MHz on {} cores",
                from / 1000,
                to / 1000,
                raised.len()
            );
        }
    }

    fn read_policy(&mut self, name: &str, dir: &Path) -> Option<Policy> {
        let boost = read(&dir.join("boost")).map(|s| s == "1");
        let cpuinfo_max = read(&dir.join("cpuinfo_max_freq"))?.parse().ok()?;
        let scaling_max = read(&dir.join("scaling_max_freq"))?.parse().ok()?;
        if boost == Some(false) {
            // With boost off the maximum is the base clock: remember it.
            self.nominal.insert(name.to_string(), cpuinfo_max);
        }
        let nominal = self.nominal.get(name).copied().or_else(|| {
            // policyN covers cpuN; CPPC reports the base clock in MHz.
            let cpu = name.trim_start_matches("policy");
            read(&self.root.join(format!("cpu{cpu}/acpi_cppc/nominal_freq")))
                .and_then(|s| s.parse::<u64>().ok())
                .map(|mhz| mhz * 1000)
        });
        Some(Policy {
            boost,
            epp: read(&dir.join("energy_performance_preference")),
            cpuinfo_max,
            scaling_max,
            nominal,
        })
    }
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(boost: Option<bool>, epp: &str, cpuinfo: u64, scaling: u64) -> Policy {
        Policy {
            boost,
            epp: Some(epp.into()),
            cpuinfo_max: cpuinfo,
            scaling_max: scaling,
            nominal: Some(3_200_000),
        }
    }

    #[test]
    fn leaves_power_saver_alone() {
        let p = policy(Some(false), "power", 3_200_000, 3_200_000);
        assert_eq!(plan(true, &p, false), None);
        // Even if the platform profile already changed, a core still on
        // Power Saver's EPP is mid-switch: leave it.
        assert_eq!(plan(false, &p, false), None);
    }

    #[test]
    fn turns_boost_back_on() {
        let p = policy(Some(false), "performance", 3_200_000, 3_200_000);
        assert_eq!(plan(false, &p, false), Some(Step::EnableBoost));
    }

    #[test]
    fn raises_a_cap_stuck_at_base() {
        let p = policy(Some(true), "performance", 4_785_000, 3_200_000);
        assert_eq!(plan(false, &p, false), Some(Step::RaiseCap(4_785_000)));
    }

    #[test]
    fn keeps_a_cap_someone_chose() {
        let p = policy(Some(true), "balance_performance", 4_785_000, 4_000_000);
        assert_eq!(plan(false, &p, false), None);
        // ...unless this pass just turned boost on, which proves the cap is ours.
        assert_eq!(plan(false, &p, true), Some(Step::RaiseCap(4_785_000)));
    }

    #[test]
    fn fixes_sysfs_end_to_end() {
        let root = std::env::temp_dir().join(format!("omen-boost-{}", std::process::id()));
        let pol = root.join("cpufreq/policy0");
        fs::create_dir_all(&pol).unwrap();
        fs::write(root.join("cpufreq/boost"), "1").unwrap();
        fs::write(pol.join("boost"), "0").unwrap();
        fs::write(pol.join("energy_performance_preference"), "performance").unwrap();
        fs::write(pol.join("cpuinfo_max_freq"), "3200000").unwrap();
        fs::write(pol.join("scaling_max_freq"), "3200000").unwrap();
        let mut guard = BoostGuard::with_root(root.clone());
        // A real kernel raises cpuinfo_max_freq when boost goes back on; a
        // plain file doesn't, so pretend by writing it after the first read.
        guard.read_policy("policy0", &pol);
        fs::write(pol.join("cpuinfo_max_freq"), "4785000").unwrap();
        guard.check(Some("performance"));
        assert_eq!(read(&pol.join("boost")).as_deref(), Some("1"));
        assert_eq!(read(&pol.join("scaling_max_freq")).as_deref(), Some("4785000"));
        // Global boost off: hands off.
        fs::write(root.join("cpufreq/boost"), "0").unwrap();
        fs::write(pol.join("boost"), "0").unwrap();
        guard.check(Some("performance"));
        assert_eq!(read(&pol.join("boost")).as_deref(), Some("0"));
        let _ = fs::remove_dir_all(root);
    }
}
