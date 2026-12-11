use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const SOCKET_PATH: &str = "/run/omen-fand.sock";
pub const DB_PATH: &str = "/var/lib/omen-fand/state.db";

/// Shown when the socket refuses us: the user isn't in the `omen` group yet
/// (setup.sh adds them, but a running session only picks it up after re-login).
pub const SOCKET_PERMISSION_HINT: &str = "Your session isn't in the 'omen' group yet. Log out and back in \
     (or reboot). To use it right now: sg omen -c omen-ui";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CurvePoint {
    pub temp_c: f32,
    pub duty_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FanCurve {
    pub points: Vec<CurvePoint>,
}

impl Default for FanCurve {
    fn default() -> Self {
        Self {
            points: vec![
                CurvePoint { temp_c: 45.0, duty_pct: 38.0 },
                CurvePoint { temp_c: 50.0, duty_pct: 42.0 },
                CurvePoint { temp_c: 55.0, duty_pct: 48.0 },
                CurvePoint { temp_c: 60.0, duty_pct: 56.0 },
                CurvePoint { temp_c: 65.0, duty_pct: 64.0 },
                CurvePoint { temp_c: 70.0, duty_pct: 72.0 },
                CurvePoint { temp_c: 75.0, duty_pct: 80.0 },
                CurvePoint { temp_c: 82.0, duty_pct: 88.0 },
                CurvePoint { temp_c: 90.0, duty_pct: 100.0 },
            ],
        }
    }
}

impl FanCurve {
    pub fn normalize(&mut self) {
        self.points.sort_by(|a, b| a.temp_c.partial_cmp(&b.temp_c).unwrap());
        if self.points.is_empty() {
            self.points = Self::default().points;
        }
        for p in &mut self.points {
            p.temp_c = p.temp_c.clamp(45.0, 90.0);
            p.duty_pct = p.duty_pct.clamp(0.0, 100.0);
        }
        self.points[0].temp_c = 45.0;
        self.points[0].duty_pct = self.points[0].duty_pct.max(38.0);
        let last = self.points.len() - 1;
        self.points[last].temp_c = 90.0;
        self.points[last].duty_pct = 100.0;
        for i in 1..self.points.len() {
            if self.points[i].temp_c <= self.points[i - 1].temp_c {
                self.points[i].temp_c = (self.points[i - 1].temp_c + 1.0).min(90.0);
            }
            if self.points[i].duty_pct < self.points[i - 1].duty_pct {
                self.points[i].duty_pct = self.points[i - 1].duty_pct;
            }
        }
    }

    pub fn duty_for_temp(&self, temp_c: f32) -> f32 {
        if self.points.is_empty() {
            return 0.0;
        }
        let t = temp_c.clamp(45.0, 90.0);
        if t <= self.points[0].temp_c {
            return self.points[0].duty_pct;
        }
        for pair in self.points.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if t >= a.temp_c && t <= b.temp_c {
                let denom = (b.temp_c - a.temp_c).max(0.001);
                let ratio = (t - a.temp_c) / denom;
                return a.duty_pct + ratio * (b.duty_pct - a.duty_pct);
            }
        }
        self.points.last().map(|p| p.duty_pct).unwrap_or(100.0)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FanMode {
    Auto,
    Curve,
    Manual,
    Max,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PowerSource {
    AC,
    Battery,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum GraphicsMode {
    Hybrid,
    Discrete,
    Optimus,
    Custom(String),
}

impl GraphicsMode {
    pub fn label(&self) -> &str {
        match self {
            Self::Hybrid => "Hybrid",
            Self::Discrete => "Discrete",
            Self::Optimus => "Optimus",
            Self::Custom(v) => v,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformMode {
    pub key: String,
    pub label: String,
}

impl PlatformMode {
    pub fn new<S: Into<String>>(value: S) -> Self {
        let key = value.into();
        let label = key
            .split('-')
            .map(|part| {
                let mut chars = part.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ");
        Self { key, label }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlTuning {
    pub moving_average_window: usize,
    pub ramp_up_pct_per_tick: f32,
    pub ramp_down_pct_per_tick: f32,
    pub on_temp_c: f32,
    pub off_temp_c: f32,
    pub critical_temp_c: f32,
    pub min_spin_pct: f32,
    pub levels: u8,
}

impl Default for ControlTuning {
    fn default() -> Self {
        Self {
            moving_average_window: 5,
            ramp_up_pct_per_tick: 24.0,
            ramp_down_pct_per_tick: 9.0,
            on_temp_c: 45.0,
            off_temp_c: 43.0,
            critical_temp_c: 95.0,
            min_spin_pct: 38.0,
            levels: 15,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub fan_mode: FanMode,
    pub manual_pct: u8,
    pub platform_mode: Option<String>,
    pub graphics_mode: Option<GraphicsMode>,
    pub max_fan: bool,
    pub curve: FanCurve,
    pub tuning: ControlTuning,
}

impl Profile {
    pub fn balanced() -> Self {
        Self {
            name: "Balanced".into(),
            fan_mode: FanMode::Curve,
            manual_pct: 50,
            platform_mode: Some("balanced".into()),
            graphics_mode: None,
            max_fan: false,
            curve: FanCurve::default(),
            tuning: ControlTuning::default(),
        }
    }

    pub fn performance() -> Self {
        let mut p = Self::balanced();
        p.name = "Performance".into();
        p.platform_mode = Some("performance".into());
        p.curve.points = vec![
            CurvePoint { temp_c: 45.0, duty_pct: 38.0 },
            CurvePoint { temp_c: 48.0, duty_pct: 44.0 },
            CurvePoint { temp_c: 52.0, duty_pct: 52.0 },
            CurvePoint { temp_c: 56.0, duty_pct: 60.0 },
            CurvePoint { temp_c: 62.0, duty_pct: 70.0 },
            CurvePoint { temp_c: 68.0, duty_pct: 80.0 },
            CurvePoint { temp_c: 75.0, duty_pct: 88.0 },
            CurvePoint { temp_c: 90.0, duty_pct: 100.0 },
        ];
        p.tuning.ramp_up_pct_per_tick = 28.0;
        p.tuning.ramp_down_pct_per_tick = 10.0;
        p
    }

    pub fn quiet() -> Self {
        let mut p = Self::balanced();
        p.name = "Quiet".into();
        p.platform_mode = Some("low-power".into());
        p.curve.points = vec![
            CurvePoint { temp_c: 45.0, duty_pct: 38.0 },
            CurvePoint { temp_c: 55.0, duty_pct: 40.0 },
            CurvePoint { temp_c: 62.0, duty_pct: 46.0 },
            CurvePoint { temp_c: 70.0, duty_pct: 58.0 },
            CurvePoint { temp_c: 80.0, duty_pct: 74.0 },
            CurvePoint { temp_c: 90.0, duty_pct: 100.0 },
        ];
        p.tuning.ramp_down_pct_per_tick = 8.0;
        p
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryBehavior {
    pub enabled: bool,
    pub battery_mode: Option<String>,
    pub restore_ac_profile: bool,
}

impl Default for BatteryBehavior {
    fn default() -> Self {
        Self {
            enabled: true,
            battery_mode: Some("balanced".into()),
            restore_ac_profile: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub board_name: String,
    pub board_id: Option<String>,
    pub platform_modes: Vec<PlatformMode>,
    pub graphics_modes: Vec<GraphicsMode>,
    pub supports_max_fan: bool,
    pub supports_graphics_mode: bool,
    pub pwm_path: Option<String>,
    pub rpm_path: Option<String>,
    pub temp_path: Option<String>,
    #[serde(default)]
    pub supports_cpu_power: bool,
    #[serde(default)]
    pub supports_gpu: bool,
    #[serde(default)]
    pub gpu_power_range_w: Option<(u32, u32)>,
    #[serde(default)]
    pub supports_charge_limit: bool,
    #[serde(default)]
    pub supports_cpu_boost: bool,
    #[serde(default)]
    pub supports_kbd_backlight: bool,
    #[serde(default)]
    pub supports_screen_brightness: bool,
    #[serde(default)]
    pub supports_airplane_mode: bool,
    #[serde(default)]
    pub charge_limit_backend: Option<ChargeLimitBackend>,
    /// Keyboard RGB zone names (e.g. left/center/right/wasd); empty = no RGB.
    #[serde(default)]
    pub kbd_zones: Vec<String>,
    #[serde(default)]
    pub lightbar_zones: u8,
    #[serde(default)]
    pub supports_win_lock: bool,
    /// Physical CPU cores (for per-core Curve Optimizer).
    #[serde(default)]
    pub cpu_cores: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SystemSettings {
    pub charge_limit_pct: Option<u8>,
    pub cpu_boost_enabled: Option<bool>,
    pub kbd_backlight_pct: Option<u8>,
    pub screen_brightness_pct: Option<u8>,
    pub airplane_mode: Option<bool>,
    pub gpu_power_limit_w: Option<u32>,
    #[serde(default)]
    pub keyboard: Option<KeyboardLighting>,
    #[serde(default)]
    pub win_lock: Option<bool>,
    #[serde(default)]
    pub ryzen: RyzenTuning,
}

// ---------- Keyboard lighting (hp-omen-extra) ----------

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum LightingEffect {
    /// Each zone shows its own colour.
    #[default]
    Static,
    /// Every zone fades in and out with its own colour.
    Breathing,
    /// The zone colours flow across the keyboard.
    Wave,
    /// A rainbow moves across the keyboard.
    RainbowWave,
    /// All zones cycle through the colour wheel together.
    Spectrum,
}

impl LightingEffect {
    pub const ALL: [LightingEffect; 5] = [
        LightingEffect::Static,
        LightingEffect::Breathing,
        LightingEffect::Wave,
        LightingEffect::RainbowWave,
        LightingEffect::Spectrum,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Static",
            Self::Breathing => "Breathing",
            Self::Wave => "Colour wave",
            Self::RainbowWave => "Rainbow wave",
            Self::Spectrum => "Spectrum",
        }
    }

    pub fn is_animated(self) -> bool {
        self != Self::Static
    }

    /// Whether the effect uses the per-zone colours.
    pub fn uses_colors(self) -> bool {
        matches!(self, Self::Static | Self::Breathing | Self::Wave)
    }
}

fn default_speed() -> u8 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeyboardLighting {
    /// One colour per zone, in the order of `Capabilities::kbd_zones`.
    pub zones: Vec<Rgb>,
    pub brightness_pct: u8,
    #[serde(default)]
    pub effect: LightingEffect,
    /// Animation speed, 1 (slow) to 10 (fast).
    #[serde(default = "default_speed")]
    pub speed: u8,
}

impl KeyboardLighting {
    pub fn omen_red(zone_count: usize) -> Self {
        Self {
            zones: vec![[255, 32, 16]; zone_count.max(1)],
            brightness_pct: 100,
            effect: LightingEffect::Static,
            speed: default_speed(),
        }
    }

    /// Colour of every zone at time `t` seconds. Shared by the daemon (which
    /// drives the LEDs) and the UI (which previews the same frames).
    pub fn frame(&self, t: f32) -> Vec<Rgb> {
        let n = self.zones.len().max(1);
        let speed = self.speed.clamp(1, 10) as f32;
        let palette: &[Rgb] = if self.zones.is_empty() { &[[255, 255, 255]] } else { &self.zones };
        (0..n)
            .map(|i| match self.effect {
                LightingEffect::Static => palette[i % palette.len()],
                LightingEffect::Breathing => {
                    let period = 6.5 - speed * 0.5; // 6 s .. 1.5 s
                    let phase = (t / period).fract();
                    let level = 0.04 + 0.96 * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()).powf(1.6);
                    scale(palette[i % palette.len()], level)
                }
                LightingEffect::Wave => {
                    let pos = (i as f32 - t * speed * 0.18).rem_euclid(palette.len() as f32);
                    let a = pos.floor() as usize % palette.len();
                    let b = (a + 1) % palette.len();
                    mix(palette[a], palette[b], smooth(pos.fract()))
                }
                LightingEffect::RainbowWave => hsv((t * speed * 0.035 + i as f32 / n as f32 * 0.6).fract()),
                LightingEffect::Spectrum => hsv((t * speed * 0.03).fract()),
            })
            .collect()
    }
}

fn smooth(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

fn scale(c: Rgb, k: f32) -> Rgb {
    c.map(|v| (v as f32 * k).round().clamp(0.0, 255.0) as u8)
}

fn mix(a: Rgb, b: Rgb, k: f32) -> Rgb {
    [0, 1, 2].map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * k).round() as u8)
}

/// Fully saturated colour for hue `h` in 0..1.
pub fn hsv(h: f32) -> Rgb {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let x = 1.0 - (h6 % 2.0 - 1.0).abs();
    let (r, g, b) = match h6 as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

// ---------- Graphics (MUX) switching ----------

/// One BIOS GPU mode. Values written to hp-wmi `gpu_mux_mode`:
/// hybrid 0, discrete 1, advanced 2, integrated 3.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum GpuMux {
    Hybrid,
    Discrete,
    Advanced,
    Integrated,
}

impl GpuMux {
    pub const ALL: [GpuMux; 4] = [GpuMux::Hybrid, GpuMux::Discrete, GpuMux::Advanced, GpuMux::Integrated];

    pub fn key(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Discrete => "discrete",
            Self::Advanced => "advanced",
            Self::Integrated => "integrated",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hybrid => "Hybrid",
            Self::Discrete => "Discrete",
            Self::Advanced => "Advanced Optimus",
            Self::Integrated => "Integrated",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Hybrid => "iGPU drives the screen, NVIDIA renders on demand (PRIME). Best battery life with full gaming power.",
            Self::Discrete => "NVIDIA drives the screen directly. Highest FPS and lowest latency, uses more power.",
            Self::Advanced => "The BIOS switches the display between GPUs on the fly.",
            Self::Integrated => "NVIDIA fully off. Maximum battery life, no dGPU.",
        }
    }

    pub fn sysfs_value(self) -> u8 {
        match self {
            Self::Hybrid => 0,
            Self::Discrete => 1,
            Self::Advanced => 2,
            Self::Integrated => 3,
        }
    }

    /// Parse sysfs text: numbers or names (`advanced`, `optimus`, `uma`, …).
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_ascii_lowercase().as_str() {
            "0" | "hybrid" | "mshybrid" => Self::Hybrid,
            "1" | "discrete" | "dgpu" => Self::Discrete,
            "2" | "advanced" | "optimus" | "advanced_optimus" => Self::Advanced,
            "3" | "integrated" | "uma" | "igpu" => Self::Integrated,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GpuInfo {
    pub available: bool,
    /// Mode the firmware is set to now (takes effect at boot).
    pub mode: Option<GpuMux>,
    /// Mode this boot started in.
    pub boot_mode: Option<GpuMux>,
    pub supported: Vec<GpuMux>,
    pub reboot_pending: bool,
    /// Which GPU actually drives the internal panel right now.
    pub routing: Option<GpuMux>,
    /// NVIDIA runtime power state ("active", "suspended", …).
    pub dgpu_power: Option<String>,
    /// Connected outputs as (connector, GPU vendor).
    pub displays: Vec<(String, String)>,
    /// Marketing names from pci.ids, e.g. "Radeon 680M", "GeForce RTX 3070 Ti Laptop GPU".
    #[serde(default)]
    pub igpu_name: Option<String>,
    #[serde(default)]
    pub dgpu_name: Option<String>,
}

/// Steam launch option for running a game on the NVIDIA GPU in Hybrid mode.
pub const PRIME_LAUNCH_OPTION: &str =
    "__NV_PRIME_RENDER_OFFLOAD=1 __GLX_VENDOR_LIBRARY_NAME=nvidia __VK_LAYER_NV_optimus=NVIDIA_only %command%";

// ---------- Power profile names ----------

/// Platform-profile names that mean "Eco" (0x100 on OMEN boards).
pub const ECO_PROFILES: [&str; 3] = ["low-power", "cool", "quiet"];

/// Friendly name for a platform profile key.
pub fn platform_label(key: &str) -> &'static str {
    match key {
        "low-power" | "cool" | "quiet" => "Eco",
        "balanced" => "Balanced",
        "performance" => "Performance",
        "balanced-performance" => "Balanced+",
        _ => "Custom",
    }
}

// ---------- Battery charge limit ----------

/// How the charge limit is enforced on this machine.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ChargeLimitBackend {
    /// Kernel `charge_control_end_threshold` (firmware enforces it, even when off).
    Kernel,
    /// hp-wmi `battery_charge_mode` (inhibit/auto); the daemon enforces it while running.
    HpWmi,
}

/// Charging resumes this many percent below the limit (HpWmi backend only).
pub const CHARGE_LIMIT_HYSTERESIS_PCT: u8 = 3;

// ---------- Ryzen tuning (ryzenadj) ----------

/// Curve Optimizer offsets are clamped to this range (undervolt only).
pub const CO_MIN: i8 = -30;
pub const CO_MAX: i8 = 0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum CoMode {
    #[default]
    Off,
    AllCore,
    PerCore,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct RyzenTuning {
    pub co_mode: CoMode,
    pub co_all: i8,
    /// One offset per physical core (index = SMU core number).
    pub co_per_core: Vec<i8>,
    /// Power limits in watts; `None` leaves the firmware/power-profile value alone.
    pub stapm_w: Option<u32>,
    pub fast_w: Option<u32>,
    pub slow_w: Option<u32>,
    /// Temperature target (Tctl) in °C.
    pub tctl_c: Option<u32>,
}

impl RyzenTuning {
    pub fn has_co(&self) -> bool {
        match self.co_mode {
            CoMode::Off => false,
            CoMode::AllCore => self.co_all != 0,
            CoMode::PerCore => self.co_per_core.iter().any(|v| *v != 0),
        }
    }

    pub fn has_limits(&self) -> bool {
        self.stapm_w.is_some() || self.fast_w.is_some() || self.slow_w.is_some() || self.tctl_c.is_some()
    }

    pub fn is_active(&self) -> bool {
        self.has_co() || self.has_limits()
    }
}

// ---------- Curve Optimizer auto-tune ----------

/// Seconds of stress per core for each test value.
pub const AUTOTUNE_PRESETS: [(&str, u32); 3] = [("Quick", 60), ("Standard", 180), ("Thorough", 600)];

/// Margin (in CO steps) added back to the most negative stable value.
pub const AUTOTUNE_MARGIN: i8 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct AutotuneStatus {
    pub running: bool,
    /// Value under test.
    pub testing: Option<i8>,
    /// Physical core under test (0-based) and how many there are.
    pub core: u8,
    pub cores: u8,
    /// 0..1 progress of the current value.
    pub step_progress: f32,
    pub secs_per_core: u32,
    /// Most negative value that passed so far.
    pub best_pass: Option<i8>,
    /// Least negative value that failed so far.
    pub first_fail: Option<i8>,
    /// Finished: suggested all-core value (best pass + margin).
    pub recommended: Option<i8>,
    pub finished: bool,
    /// Human-readable progress log, newest last.
    pub log: Vec<String>,
}

/// Outcome of one ryzenadj setting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TuneResult {
    /// "Curve Optimizer", "STAPM limit", …
    pub item: String,
    pub ok: bool,
    /// Human explanation, e.g. "54 W" or "the CPU firmware refused it".
    pub detail: String,
}

/// Runtime state of the Ryzen tuning, reported with every snapshot.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RyzenStatus {
    pub available: bool,
    /// Why tuning is unavailable (no ryzenadj, not an AMD mobile CPU, …).
    pub unavailable_reason: Option<String>,
    pub applied: bool,
    /// The previous boot ended while tuning was active and the daemon did not
    /// stop cleanly (freeze, hard reset). Tuning stays off until re-enabled.
    pub held_after_crash: bool,
    pub last_error: Option<String>,
    /// Result of each setting in the last apply.
    #[serde(default)]
    pub results: Vec<TuneResult>,
    /// `Some(false)` once the SMU has refused a Curve Optimizer write.
    #[serde(default)]
    pub co_supported: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppState {
    pub active_profile: String,
    pub last_ac_profile: String,
    pub profiles: Vec<Profile>,
    pub battery_behavior: BatteryBehavior,
    pub capabilities: Capabilities,
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub system_settings: SystemSettings,
}

impl AppState {
    pub fn default_with_caps(caps: Capabilities) -> Self {
        let eco = ["low-power", "cool", "quiet"]
            .into_iter()
            .find(|e| caps.platform_modes.iter().any(|m| m.key == *e));
        let battery_mode = if let Some(eco) = eco {
            Some(eco.into())
        } else if caps.platform_modes.iter().any(|m| m.key == "balanced") {
            Some("balanced".into())
        } else {
            caps.platform_modes.first().map(|m| m.key.clone())
        };
        Self {
            active_profile: "Balanced".into(),
            last_ac_profile: "Performance".into(),
            profiles: vec![Profile::quiet(), Profile::balanced(), Profile::performance()],
            battery_behavior: BatteryBehavior {
                battery_mode,
                ..Default::default()
            },
            capabilities: caps,
            poll_interval_ms: 500,
            system_settings: SystemSettings::default(),
        }
    }

    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    pub fn profile_mut(&mut self, name: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.name == name)
    }

    pub fn active(&self) -> &Profile {
        self.profile(&self.active_profile)
            .unwrap_or_else(|| self.profiles.first().expect("profiles"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryPoint {
    pub ts: DateTime<Utc>,
    pub temp_c: f32,
    pub rpm: u32,
    pub duty_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveTelemetry {
    pub cpu_temp_c: f32,
    pub rpm: u32,
    pub duty_pct: f32,
    pub avg_temp_c: f32,
    pub power_source: PowerSource,
    pub current_platform_mode: Option<String>,
    pub max_fan_active: bool,
    pub graphics_mode: Option<GraphicsMode>,
    pub history: Vec<TelemetryPoint>,
    pub cpu_freq_mhz: Option<u32>,
    pub cpu_load_pct: Option<f32>,
    pub cpu_power_w: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub gpu_hotspot_c: Option<f32>,
    pub gpu_power_w: Option<f32>,
    pub battery_pct: Option<f32>,
    pub battery_health_pct: Option<f32>,
    #[serde(default)]
    pub battery_status: Option<String>,
    /// hp-wmi battery_charge_mode (auto, inhibit, hold, …).
    #[serde(default)]
    pub battery_charge_mode: Option<String>,
    #[serde(default)]
    pub win_lock: Option<bool>,
    #[serde(default)]
    pub ryzen: RyzenStatus,
    #[serde(default)]
    pub gpu: GpuInfo,
    #[serde(default)]
    pub autotune: AutotuneStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub state: AppState,
    pub live: LiveTelemetry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    #[serde(alias = "GetState")]
    GetSnapshot,
    SetActiveProfile { name: String },
    SetPlatformMode { profile: String, mode: Option<String> },
    SetFanMode { profile: String, mode: FanMode },
    SetManualDuty { profile: String, duty_pct: u8 },
    SetCurve { profile: String, curve: FanCurve },
    SetMaxFan { profile: String, enabled: bool },
    SetGraphicsMode { profile: String, mode: Option<GraphicsMode> },
    SetBatteryBehavior { enabled: bool, battery_mode: Option<String>, restore_ac_profile: bool },
    SetChargeLimit { pct: u8 },
    SetCpuBoost { enabled: bool },
    SetKeyboardBacklight { pct: u8 },
    SetScreenBrightness { pct: u8 },
    SetAirplaneMode { enabled: bool },
    SetGpuPowerLimit { watts: u32 },
    /// Set every keyboard zone (and brightness) at once.
    SetKeyboardLighting { lighting: KeyboardLighting },
    SetWinLock { enabled: bool },
    /// Apply new Ryzen tuning (Curve Optimizer and/or power limits).
    SetRyzenTuning { tuning: RyzenTuning },
    /// Clear the crash hold and apply the saved tuning again.
    ResumeRyzenTuning,
    /// Switch the BIOS GPU mode (takes effect after a reboot).
    SetGpuMux { mode: GpuMux },
    /// Find the most negative stable all-core Curve Optimizer value.
    StartAutotune { secs_per_core: u32 },
    StopAutotune,
    /// Save and apply the auto-tune's recommended all-core value.
    ApplyAutotune,
    Reload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Response {
    Snapshot(Snapshot),
    Error { message: String },
}

pub fn quantize_pct(v: f32, steps: u8) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let levels = steps.max(2) as f32;
    let bucket = 100.0 / (levels - 1.0);
    (v / bucket).round() * bucket
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_produce_one_colour_per_zone() {
        let mut l = KeyboardLighting::omen_red(4);
        l.zones = vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
        for e in LightingEffect::ALL {
            l.effect = e;
            for t in [0.0, 0.37, 2.5, 100.0] {
                assert_eq!(l.frame(t).len(), 4, "{e:?}");
            }
        }
        l.effect = LightingEffect::Static;
        assert_eq!(l.frame(3.0), l.zones);
    }

    #[test]
    fn breathing_reaches_dark_and_full() {
        let mut l = KeyboardLighting::omen_red(1);
        l.zones = vec![[200, 100, 50]];
        l.effect = LightingEffect::Breathing;
        let levels: Vec<u8> = (0..200).map(|i| l.frame(i as f32 * 0.05)[0][0]).collect();
        assert!(*levels.iter().min().unwrap() < 20);
        assert!(*levels.iter().max().unwrap() > 190);
    }

    #[test]
    fn gpu_mux_parses_numbers_and_names() {
        assert_eq!(GpuMux::parse("1\n"), Some(GpuMux::Discrete));
        assert_eq!(GpuMux::parse("optimus"), Some(GpuMux::Advanced));
        assert_eq!(GpuMux::parse("uma"), Some(GpuMux::Integrated));
        assert_eq!(GpuMux::parse("x"), None);
        for m in GpuMux::ALL {
            assert_eq!(GpuMux::parse(&m.sysfs_value().to_string()), Some(m));
        }
    }

    #[test]
    fn hue_wheel_hits_primaries() {
        assert_eq!(hsv(0.0), [255, 0, 0]);
        assert_eq!(hsv(1.0 / 3.0)[1], 255);
        assert_eq!(hsv(2.0 / 3.0)[2], 255);
    }
}
