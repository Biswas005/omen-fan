//! BIOS GPU MUX switching, using the same hp-wmi interface as OMEN Space:
//! `gpu_mux_mode` (0 hybrid, 1 discrete, 2 advanced, 3 integrated) with
//! `gpu_mux_supported_modes`, and OMEN Control's string `graphics_mode`
//! (hybrid/discrete/optimus) as a fallback. A switch takes effect at the next
//! boot, so the mode the machine booted in is kept in /run (cleared on
//! reboot) to tell whether a reboot is still pending, even across daemon
//! restarts.

use anyhow::{bail, Result};
use omen_core::{GpuInfo, GpuMux};
use std::{fs, path::Path};
use tracing::{info, warn};

const MUX: &str = "/sys/devices/platform/hp-wmi/gpu_mux_mode";
const MUX_SUPPORTED: &str = "/sys/devices/platform/hp-wmi/gpu_mux_supported_modes";
const GRAPHICS_MODE: &str = "/sys/devices/platform/hp-wmi/graphics_mode";
const GRAPHICS_MODES: &str = "/sys/devices/platform/hp-wmi/graphics_modes";
const BOOT_MODE: &str = "/run/omen-fand/gpu-boot-mode";

fn read(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn firmware_mode() -> Option<GpuMux> {
    read(MUX).and_then(|s| GpuMux::parse(&s)).or_else(|| read(GRAPHICS_MODE).and_then(|s| GpuMux::parse(&s)))
}

pub fn available() -> bool {
    Path::new(MUX).exists() || Path::new(GRAPHICS_MODE).exists()
}

fn supported() -> Vec<GpuMux> {
    let text = read(MUX_SUPPORTED).or_else(|| read(GRAPHICS_MODES)).unwrap_or_default();
    let mut found: Vec<GpuMux> = GpuMux::ALL
        .into_iter()
        .filter(|m| text.split_whitespace().any(|t| GpuMux::parse(t) == Some(*m)))
        .collect();
    if found.is_empty() && available() {
        found = vec![GpuMux::Hybrid, GpuMux::Discrete];
    }
    if let Some(cur) = firmware_mode() {
        if !found.contains(&cur) {
            found.push(cur);
        }
    }
    found.sort_by_key(|m| m.sysfs_value());
    found
}

/// (has NVIDIA, has iGPU, NVIDIA runtime power state). Reads sysfs only, so it
/// never wakes a suspended dGPU.
fn topology() -> (bool, bool, Option<String>) {
    let (mut nv, mut igpu, mut power) = (false, false, None);
    if let Ok(dir) = fs::read_dir("/sys/bus/pci/devices") {
        for e in dir.flatten() {
            let p = e.path();
            if !fs::read_to_string(p.join("class")).unwrap_or_default().trim().starts_with("0x03") {
                continue;
            }
            match fs::read_to_string(p.join("vendor")).unwrap_or_default().trim() {
                "0x10de" => {
                    nv = true;
                    if power.is_none() {
                        power = fs::read_to_string(p.join("power/runtime_status")).ok().map(|s| s.trim().to_string());
                    }
                }
                "0x1002" | "0x8086" => igpu = true,
                _ => {}
            }
        }
    }
    (nv, igpu, power)
}

fn vendor_name(id: &str) -> &'static str {
    match id {
        "0x10de" => "NVIDIA",
        "0x1002" => "AMD",
        "0x8086" => "Intel",
        _ => "GPU",
    }
}

/// Connected DRM outputs as (connector, vendor), skipping suspended devices.
fn displays() -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let Ok(dir) = fs::read_dir("/sys/class/drm") else { return out };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some((_, connector)) = name.split_once('-') else { continue };
        if !name.starts_with("card") {
            continue;
        }
        let p = e.path();
        let suspended = ["device/power/runtime_status", "device/device/power/runtime_status"]
            .iter()
            .any(|r| fs::read_to_string(p.join(r)).is_ok_and(|s| s.trim() == "suspended"));
        if suspended || fs::read_to_string(p.join("status")).unwrap_or_default().trim() != "connected" {
            continue;
        }
        let vendor = ["device/vendor", "device/device/vendor"]
            .iter()
            .find_map(|r| fs::read_to_string(p.join(r)).ok())
            .unwrap_or_default();
        let vendor = vendor.trim();
        out.push((connector.to_string(), vendor_name(vendor).to_string(), vendor == "0x10de"));
    }
    out.sort();
    out
}

/// Names of the iGPU and the NVIDIA dGPU from pci.ids, e.g. "Radeon 680M"
/// and "GeForce RTX 3070 Ti Laptop GPU".
fn gpu_names() -> (Option<String>, Option<String>) {
    let mut ids: Vec<(String, String)> = Vec::new();
    if let Ok(dir) = fs::read_dir("/sys/bus/pci/devices") {
        for e in dir.flatten() {
            let p = e.path();
            if !fs::read_to_string(p.join("class")).unwrap_or_default().trim().starts_with("0x03") {
                continue;
            }
            let id = |f: &str| fs::read_to_string(p.join(f)).ok().map(|s| s.trim().trim_start_matches("0x").to_lowercase());
            if let (Some(v), Some(d)) = (id("vendor"), id("device")) {
                ids.push((v, d));
            }
        }
    }
    let db = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]
        .iter()
        .find_map(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let lookup = |vendor: &str, device: &str| -> Option<String> {
        let mut in_vendor = false;
        for line in db.lines() {
            if !line.starts_with('\t') && !line.starts_with('#') {
                in_vendor = line.starts_with(vendor);
            } else if in_vendor && line.starts_with('\t') && !line.starts_with("\t\t") {
                let l = line.trim_start();
                if l.starts_with(device) {
                    let name = l[device.len()..].trim();
                    // "GA104M [GeForce RTX 3070 Ti Mobile / Max-Q]" -> text in brackets
                    let name = match (name.find('['), name.rfind(']')) {
                        (Some(a), Some(b)) if b > a => &name[a + 1..b],
                        _ => name,
                    };
                    return Some(name.trim().to_string());
                }
            }
        }
        None
    };
    let mut igpu = None;
    let mut dgpu = None;
    for (v, d) in ids {
        let name = lookup(&v, &d);
        match v.as_str() {
            "10de" => dgpu = dgpu.or(name.or(Some("NVIDIA GPU".into()))),
            "1002" => igpu = igpu.or(name.map(|n| if n.starts_with("Radeon") { n } else { format!("Radeon {n}") }).or(Some("AMD Radeon".into()))),
            "8086" => igpu = igpu.or(name.or(Some("Intel Graphics".into()))),
            _ => {}
        }
    }
    (igpu, dgpu)
}

pub struct GpuSwitch {
    names: (Option<String>, Option<String>),
}

impl GpuSwitch {
    /// Remember the mode this boot started with (once per boot).
    pub fn init() -> Self {
        if !Path::new(BOOT_MODE).exists() {
            if let Some(m) = firmware_mode() {
                if let Some(dir) = Path::new(BOOT_MODE).parent() {
                    let _ = fs::create_dir_all(dir);
                }
                let _ = fs::write(BOOT_MODE, m.key());
            }
        }
        Self { names: gpu_names() }
    }

    pub fn info(&self) -> GpuInfo {
        if !available() {
            return GpuInfo::default();
        }
        let mode = firmware_mode();
        let boot_mode = read(BOOT_MODE).and_then(|s| GpuMux::parse(&s));
        let (nv, igpu, dgpu_power) = topology();
        let shown = displays();
        let panel_on_nvidia = shown.iter().any(|(c, _, nvidia)| c.starts_with("eDP") && *nvidia);
        let routing = if panel_on_nvidia || (nv && !igpu) {
            Some(GpuMux::Discrete)
        } else if nv && igpu {
            Some(GpuMux::Hybrid)
        } else if igpu {
            Some(GpuMux::Integrated)
        } else {
            None
        };
        GpuInfo {
            available: true,
            mode,
            boot_mode,
            supported: supported(),
            reboot_pending: matches!((mode, boot_mode), (Some(m), Some(b)) if m != b),
            routing,
            dgpu_power,
            displays: shown.into_iter().map(|(c, v, _)| (c, v)).collect(),
            igpu_name: self.names.0.clone(),
            dgpu_name: self.names.1.clone(),
        }
    }

    pub fn set(&self, mode: GpuMux) -> Result<()> {
        let supported = supported();
        if !supported.contains(&mode) {
            bail!(
                "{} isn't supported by this laptop's BIOS (supported: {})",
                mode.label(),
                supported.iter().map(|m| m.label()).collect::<Vec<_>>().join(", ")
            );
        }
        // Numeric interface first (OMEN Space's), then OMEN Control's string one.
        let attempts: [(&str, String); 2] = [
            (MUX, mode.sysfs_value().to_string()),
            (
                GRAPHICS_MODE,
                match mode {
                    GpuMux::Advanced => "optimus".into(),
                    m => m.key().into(),
                },
            ),
        ];
        let mut last_err = String::from("no MUX interface found");
        for (path, value) in attempts {
            if !Path::new(path).exists() {
                continue;
            }
            match fs::write(path, &value) {
                Ok(()) if firmware_mode() == Some(mode) => {
                    info!("GPU mode set to {} via {path} (reboot to apply)", mode.key());
                    return Ok(());
                }
                Ok(()) => last_err = format!("{path} accepted '{value}' but still reads back the old mode"),
                Err(e) => last_err = format!("{path}: {e}"),
            }
            warn!("GPU switch: {last_err}");
        }
        bail!("the BIOS refused the switch ({last_err})")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bracket_name_extraction() {
        let name = "GA104M [GeForce RTX 3070 Ti Mobile / Max-Q]";
        let n = match (name.find('['), name.rfind(']')) {
            (Some(a), Some(b)) if b > a => &name[a + 1..b],
            _ => name,
        };
        assert_eq!(n, "GeForce RTX 3070 Ti Mobile / Max-Q");
    }
}
