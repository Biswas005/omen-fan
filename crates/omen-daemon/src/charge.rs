//! Battery charge limit.
//!
//! Two backends, picked automatically:
//!  * `Kernel`: `/sys/class/power_supply/BAT*/charge_control_end_threshold`.
//!    The firmware enforces it, also while the laptop is off.
//!  * `HpWmi`: `/sys/devices/platform/hp-wmi/battery_charge_mode` (HP WMI
//!    0x2B). Most OMEN boards have no kernel threshold, so the daemon stops
//!    charging ("inhibit") at the limit and resumes ("auto") a few percent
//!    below it. This only works while the daemon is running.

use crate::hardware_ext as hwext;
use anyhow::{Context, Result};
use omen_core::{ChargeLimitBackend, CHARGE_LIMIT_HYSTERESIS_PCT};
use std::{fs, path::Path};

const HP_MODE: &str = "/sys/devices/platform/hp-wmi/battery_charge_mode";

pub fn backend() -> Option<ChargeLimitBackend> {
    if hwext::charge_limit_path().is_some() {
        Some(ChargeLimitBackend::Kernel)
    } else if read_hp_mode().is_some() {
        Some(ChargeLimitBackend::HpWmi)
    } else {
        None
    }
}

pub fn read_hp_mode() -> Option<String> {
    if !Path::new(HP_MODE).exists() {
        return None;
    }
    fs::read_to_string(HP_MODE).ok().map(|s| s.trim().to_string())
}

fn write_hp_mode(mode: &str) -> Result<()> {
    fs::write(HP_MODE, mode).with_context(|| format!("write battery_charge_mode={mode}"))
}

/// What the limiter wants the firmware to do, given the battery level.
/// `None` means "leave it as it is" (inside the hysteresis band).
pub fn decide(limit: u8, pct: f32, inhibited: bool) -> Option<bool> {
    if limit >= 100 {
        return inhibited.then_some(false);
    }
    if pct >= limit as f32 {
        (!inhibited).then_some(true)
    } else if pct <= limit.saturating_sub(CHARGE_LIMIT_HYSTERESIS_PCT) as f32 {
        inhibited.then_some(false)
    } else {
        None
    }
}

pub struct ChargeLimiter {
    pub backend: Option<ChargeLimitBackend>,
}

impl ChargeLimiter {
    pub fn new() -> Self {
        Self { backend: backend() }
    }

    /// Called when the user changes the limit (and once at startup).
    pub fn set_limit(&self, pct: u8) -> Result<()> {
        let pct = pct.clamp(50, 100);
        match self.backend {
            Some(ChargeLimitBackend::Kernel) => hwext::apply_charge_limit(pct),
            Some(ChargeLimitBackend::HpWmi) => {
                self.enforce(pct);
                Ok(())
            }
            None => anyhow::bail!("this laptop has no charge limit control"),
        }
    }

    /// Called periodically. Only the HpWmi backend needs it.
    pub fn enforce(&self, limit: u8) {
        if self.backend != Some(ChargeLimitBackend::HpWmi) {
            return;
        }
        let Some((pct, _)) = hwext::read_battery() else { return };
        let Some(mode) = read_hp_mode() else { return };
        let inhibited = mode == "inhibit" || mode == "hold";
        if let Some(stop) = decide(limit, pct, inhibited) {
            let target = if stop { "inhibit" } else { "auto" };
            match write_hp_mode(target) {
                Ok(()) => tracing::info!("charge limit {limit}%: battery {pct:.0}% -> {target}"),
                Err(err) => tracing::warn!("charge limit: {err:#}"),
            }
        }
    }

    /// Hand charging back to the firmware (limit removed or daemon uninstall).
    pub fn release(&self) {
        if self.backend == Some(ChargeLimitBackend::HpWmi) && read_hp_mode().as_deref() != Some("auto") {
            let _ = write_hp_mode("auto");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::decide;

    #[test]
    fn stops_at_limit_and_resumes_below_band() {
        assert_eq!(decide(80, 80.0, false), Some(true));
        assert_eq!(decide(80, 79.0, true), None); // inside the band: keep holding
        assert_eq!(decide(80, 77.0, true), Some(false));
        assert_eq!(decide(80, 70.0, false), None); // already charging
        assert_eq!(decide(80, 85.0, true), None); // already stopped
    }

    #[test]
    fn limit_100_always_releases() {
        assert_eq!(decide(100, 100.0, true), Some(false));
        assert_eq!(decide(100, 50.0, false), None);
    }
}
