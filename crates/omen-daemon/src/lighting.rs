//! Keyboard RGB, lightbar and Windows-key lock, as exposed by the
//! `hp-omen-extra` companion driver through the LED multicolor class:
//!
//!   /sys/class/leds/hp::kbd_zoned_backlight-{left,center,right,wasd}
//!   /sys/class/leds/hp::kbd_zoned_backlight-N   (other zone counts)
//!   /sys/class/leds/hp::kbd_backlight           (single zone)
//!   /sys/class/leds/hp::lightbar-N
//!   /sys/devices/platform/hp-omen-extra/win_lock
//!
//! Each LED takes `multi_intensity` ("R G B", 0-255) and `brightness`
//! (0-max_brightness).

use anyhow::{bail, Context, Result};
use omen_core::{KeyboardLighting, Rgb};
use parking_lot::Mutex;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

/// ~15 fps: smooth enough for breathing/waves, light on the EC (the driver
/// batches the four zone writes of a frame into one WMI call).
const FRAME: Duration = Duration::from_millis(66);

const LEDS: &str = "/sys/class/leds";
const WIN_LOCK: &str = "/sys/devices/platform/hp-omen-extra/win_lock";
const FOUR_ZONES: [&str; 4] = ["left", "center", "right", "wasd"];

#[derive(Clone, Default)]
pub struct Lighting {
    /// (zone name, LED directory)
    kbd: Vec<(String, PathBuf)>,
    lightbar: Vec<PathBuf>,
}

fn led(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(LEDS).join(name);
    p.join("multi_intensity").exists().then_some(p)
}

impl Lighting {
    pub fn detect() -> Self {
        let mut kbd = Vec::new();
        let named: Vec<_> = FOUR_ZONES
            .iter()
            .filter_map(|z| led(&format!("hp::kbd_zoned_backlight-{z}")).map(|p| (z.to_string(), p)))
            .collect();
        if named.len() == FOUR_ZONES.len() {
            kbd = named;
        } else {
            for i in 0..8 {
                match led(&format!("hp::kbd_zoned_backlight-{i}")) {
                    Some(p) => kbd.push((format!("zone {}", i + 1), p)),
                    None => break,
                }
            }
            if kbd.is_empty() {
                if let Some(p) = led("hp::kbd_backlight") {
                    kbd.push(("keyboard".into(), p));
                }
            }
        }
        let lightbar = (0..8).map_while(|i| led(&format!("hp::lightbar-{i}"))).collect();
        Self { kbd, lightbar }
    }

    pub fn zone_names(&self) -> Vec<String> {
        self.kbd.iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn lightbar_zones(&self) -> u8 {
        self.lightbar.len() as u8
    }

    pub fn supports_win_lock() -> bool {
        PathBuf::from(WIN_LOCK).exists()
    }

    /// Set brightness and the first frame of `lighting`.
    pub fn apply(&self, lighting: &KeyboardLighting) -> Result<()> {
        if self.kbd.is_empty() {
            bail!("no RGB keyboard found (is the hp-omen-extra module loaded?)");
        }
        let pct = lighting.brightness_pct.min(100) as u32;
        let frame = lighting.frame(0.0);
        for (i, (_, dir)) in self.kbd.iter().enumerate() {
            // A short list repeats its last colour; an empty one means white.
            let color: Rgb = frame.get(i).or_else(|| frame.last()).copied().unwrap_or([255, 255, 255]);
            write_led(dir, color, pct)?;
        }
        Ok(())
    }

    /// Colours only (brightness unchanged): one animation frame.
    fn write_colors(&self, colors: &[Rgb]) {
        for (i, (_, dir)) in self.kbd.iter().enumerate() {
            if let Some(c) = colors.get(i).or_else(|| colors.last()) {
                let _ = fs::write(dir.join("multi_intensity"), format!("{} {} {}", c[0], c[1], c[2]));
            }
        }
        if !self.lightbar.is_empty() && !colors.is_empty() {
            let n = colors.len() as u32;
            let avg = [0, 1, 2].map(|k| (colors.iter().map(|c| c[k] as u32).sum::<u32>() / n) as u8);
            for dir in &self.lightbar {
                let _ = fs::write(dir.join("multi_intensity"), format!("{} {} {}", avg[0], avg[1], avg[2]));
            }
        }
    }

    /// The lightbar follows the average keyboard colour, so a single
    /// "keyboard" setting covers machines that have both.
    pub fn apply_lightbar(&self, lighting: &KeyboardLighting) -> Result<()> {
        if self.lightbar.is_empty() || lighting.zones.is_empty() {
            return Ok(());
        }
        let n = lighting.zones.len() as u32;
        let avg = [0, 1, 2].map(|c| (lighting.zones.iter().map(|z| z[c] as u32).sum::<u32>() / n) as u8);
        for dir in &self.lightbar {
            write_led(dir, avg, lighting.brightness_pct.min(100) as u32)?;
        }
        Ok(())
    }

    /// Current colours as the driver reports them (used to seed settings).
    pub fn read(&self) -> Option<KeyboardLighting> {
        let first = self.kbd.first()?;
        let max = read_u32(&first.1.join("max_brightness")).unwrap_or(255).max(1);
        let cur = read_u32(&first.1.join("brightness")).unwrap_or(max);
        let zones = self
            .kbd
            .iter()
            .map(|(_, dir)| {
                let text = fs::read_to_string(dir.join("multi_intensity")).unwrap_or_default();
                let v: Vec<u8> = text.split_whitespace().filter_map(|s| s.parse::<u32>().ok()).map(|x| x.min(255) as u8).collect();
                [v.first().copied().unwrap_or(255), v.get(1).copied().unwrap_or(255), v.get(2).copied().unwrap_or(255)]
            })
            .collect();
        Some(KeyboardLighting { zones, brightness_pct: ((cur * 100) / max) as u8, ..KeyboardLighting::omen_red(0) })
    }
}

fn read_u32(p: &Path) -> Option<u32> {
    fs::read_to_string(p).ok()?.trim().parse().ok()
}

fn write_led(dir: &Path, color: Rgb, pct: u32) -> Result<()> {
    let max = read_u32(&dir.join("max_brightness")).unwrap_or(255);
    fs::write(dir.join("multi_intensity"), format!("{} {} {}", color[0], color[1], color[2]))
        .with_context(|| format!("write {}/multi_intensity", dir.display()))?;
    fs::write(dir.join("brightness"), ((pct * max) / 100).to_string())
        .with_context(|| format!("write {}/brightness", dir.display()))?;
    Ok(())
}

pub fn read_win_lock() -> Option<bool> {
    fs::read_to_string(WIN_LOCK).ok().map(|s| s.trim() == "1")
}

pub fn apply_win_lock(enabled: bool) -> Result<()> {
    fs::write(WIN_LOCK, if enabled { "1" } else { "0" }).context("write win_lock (is hp-omen-extra loaded?)")
}

/// Background thread that animates the keyboard for the non-static effects.
pub struct Engine {
    current: Arc<Mutex<Option<KeyboardLighting>>>,
}

impl Engine {
    pub fn start(lighting: Lighting) -> Self {
        let current: Arc<Mutex<Option<KeyboardLighting>>> = Arc::new(Mutex::new(None));
        let shared = current.clone();
        thread::Builder::new()
            .name("rgb-effects".into())
            .spawn(move || {
                let start = Instant::now();
                loop {
                    let active = shared.lock().clone();
                    match active {
                        Some(l) if l.effect.is_animated() && l.brightness_pct > 0 => {
                            lighting.write_colors(&l.frame(start.elapsed().as_secs_f32()));
                            thread::sleep(FRAME);
                        }
                        _ => thread::sleep(Duration::from_millis(250)),
                    }
                }
            })
            .expect("spawn rgb-effects thread");
        Self { current }
    }

    /// Animate `l` (or stop animating when it's static / None).
    pub fn set(&self, l: Option<KeyboardLighting>) {
        *self.current.lock() = l.filter(|l| l.effect.is_animated());
    }
}
