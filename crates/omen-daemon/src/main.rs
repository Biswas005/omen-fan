use anyhow::{Context, Result};
use chrono::Utc;
use omen_core::*;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tracing::{error, info, warn};

mod autotune;
mod boost;
mod charge;
mod gpu;
mod hardware_ext;
mod lighting;
mod ryzen;
use hardware_ext as hwext;

/// Slow housekeeping (charge limiter, resume check) runs this often.
const SLOW_TICK: Duration = Duration::from_secs(10);

fn main() -> Result<()> {
    // `omen-daemon --stress SECS`: the auto-tune's stress worker.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--stress") {
        let secs = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(60);
        std::process::exit(autotune::stress_main(secs));
    }

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let daemon = Arc::new(Mutex::new(Daemon::new(PathBuf::from(DB_PATH))?));
    daemon.lock().apply_startup()?;

    let worker = daemon.clone();
    thread::spawn(move || loop {
        let sleep_ms = {
            let mut d = worker.lock();
            if let Err(err) = d.tick() {
                error!("tick failed: {err:#}");
            }
            d.state.poll_interval_ms.max(250)
        };
        thread::sleep(Duration::from_millis(sleep_ms));
    });

    let tuner = daemon.clone();
    thread::Builder::new().name("autotune".into()).spawn(move || autotune_worker(tuner))?;

    serve(daemon)
}

/// Runs auto-tune steps without holding the daemon lock during stress.
fn autotune_worker(daemon: Arc<Mutex<Daemon>>) {
    loop {
        thread::sleep(Duration::from_secs(1));
        let job = daemon.lock().autotune_next_job();
        let Some((value, cpus, secs)) = job else { continue };
        let mut passed = true;
        let mut why = String::new();
        'cores: for (i, cpu) in cpus.iter().enumerate() {
            {
                let mut d = daemon.lock();
                if !d.autotune.status.running {
                    passed = false;
                    why = "stopped".into();
                    break;
                }
                d.autotune.status.core = i as u8;
            }
            let mut child = match autotune::spawn_stress(*cpu, secs) {
                Ok(c) => c,
                Err(e) => {
                    passed = false;
                    why = format!("couldn't start the stress test: {e}");
                    break;
                }
            };
            let started = Instant::now();
            loop {
                thread::sleep(Duration::from_millis(500));
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if !status.success() {
                            passed = false;
                            why = format!("core {i} miscalculated");
                            break 'cores;
                        }
                        break;
                    }
                    Ok(None) => {
                        let mut d = daemon.lock();
                        if !d.autotune.status.running {
                            let _ = child.kill();
                            let _ = child.wait();
                            passed = false;
                            why = "stopped".into();
                            break 'cores;
                        }
                        let frac = (started.elapsed().as_secs_f32() / secs as f32).min(1.0);
                        d.autotune.status.step_progress = (i as f32 + frac) / cpus.len() as f32;
                    }
                    Err(e) => {
                        passed = false;
                        why = format!("stress test error: {e}");
                        break 'cores;
                    }
                }
            }
        }
        daemon.lock().autotune_finish_step(value, passed, &why);
    }
}

fn serve(daemon: Arc<Mutex<Daemon>>) -> Result<()> {
    let path = Path::new(SOCKET_PATH);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    // With an `omen` group (created by setup.sh), only its members and root
    // may talk to the daemon: it can undervolt the CPU. Without it, keep the
    // old open socket so existing installs don't break.
    match group_gid("omen") {
        Some(gid) => {
            std::os::unix::fs::chown(path, Some(0), Some(gid)).ok();
            fs::set_permissions(path, fs::Permissions::from_mode(0o660)).ok();
        }
        None => {
            fs::set_permissions(path, fs::Permissions::from_mode(0o666)).ok();
        }
    }
    info!("listening on {}", path.display());

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let daemon = daemon.clone();
                thread::spawn(move || {
                    if let Err(err) = handle_client(stream, daemon) {
                        error!("client: {err:#}");
                    }
                });
            }
            Err(err) => warn!("accept failed: {err}"),
        }
    }
    Ok(())
}

fn group_gid(name: &str) -> Option<u32> {
    fs::read_to_string("/etc/group")
        .ok()?
        .lines()
        .find_map(|l| {
            let mut f = l.split(':');
            (f.next()? == name).then(|| f.nth(1)?.parse().ok())?
        })
}

fn handle_client(mut stream: UnixStream, daemon: Arc<Mutex<Daemon>>) -> Result<()> {
    let mut line = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut line)?;
    if line.trim().is_empty() {
        return Ok(());
    }
    let req: Request = serde_json::from_str(&line)?;
    let resp = daemon.lock().handle(req);
    stream.write_all(serde_json::to_string(&resp)?.as_bytes())?;
    stream.write_all(b"\n")?;
    Ok(())
}

struct Daemon {
    db_path: PathBuf,
    state: AppState,
    hw: Hardware,
    applied_duty_pct: f32,
    temp_history: VecDeque<f32>,
    telemetry_history: VecDeque<TelemetryPoint>,
    power_source: PowerSource,
    max_fan_active: bool,
    graphics_mode: Option<GraphicsMode>,
    cpu_load: hwext::CpuLoadTracker,
    rapl: hwext::RaplTracker,
    last_cpu_load_pct: Option<f32>,
    last_cpu_power_w: Option<f32>,
    gpu_cache: Option<hwext::GpuTelemetry>,
    gpu_last_poll: Option<Instant>,
    tick_count: u64,
    lighting: lighting::Lighting,
    charger: charge::ChargeLimiter,
    ryzen: ryzen::Ryzen,
    resume: ryzen::ResumeDetector,
    last_slow_tick: Instant,
    // WMI-backed values, refreshed on the slow tick rather than per snapshot
    // (the UI polls twice a second).
    charge_mode: Option<String>,
    win_lock: Option<bool>,
    rgb: lighting::Engine,
    gpu: gpu::GpuSwitch,
    gpu_info: GpuInfo,
    autotune: autotune::Autotune,
    boost: boost::BoostGuard,
}

impl Daemon {
    fn new(db_path: PathBuf) -> Result<Self> {
        let hw = Hardware::detect();
        let lighting = lighting::Lighting::detect();
        let charger = charge::ChargeLimiter::new();
        let mut ryzen = ryzen::Ryzen::detect();
        let (autotune, autotune_crashed) = autotune::Autotune::load();
        if autotune_crashed {
            // The freeze was the auto-tune's own test value: no crash hold.
            warn!("auto-tune: previous boot froze during a test value; continuing with a safer one");
            ryzen.clear_hold();
        }
        let mut state = load_or_init_db(&db_path, &hw)?;
        fill_runtime_caps(&mut state.capabilities, &lighting, &charger, &ryzen);
        info!(
            "board {} | rgb zones {:?} | charge limit {:?} | ryzen tuning {}",
            state.capabilities.board_name,
            state.capabilities.kbd_zones,
            state.capabilities.charge_limit_backend,
            ryzen.status.unavailable_reason.as_deref().unwrap_or("available"),
        );
        if ryzen.status.held_after_crash {
            warn!("previous session ended uncleanly with Ryzen tuning active; tuning held until re-enabled");
        }
        let rgb = lighting::Engine::start(lighting.clone());
        let gpu = gpu::GpuSwitch::init();
        let gpu_info = gpu.info();
        Ok(Self {
            db_path,
            state,
            hw,
            applied_duty_pct: 0.0,
            temp_history: VecDeque::with_capacity(8),
            telemetry_history: VecDeque::with_capacity(240),
            power_source: PowerSource::Unknown,
            max_fan_active: false,
            graphics_mode: None,
            cpu_load: hwext::CpuLoadTracker::default(),
            rapl: hwext::RaplTracker::new(),
            last_cpu_load_pct: None,
            last_cpu_power_w: None,
            gpu_cache: None,
            gpu_last_poll: None,
            tick_count: 0,
            lighting,
            charger,
            ryzen,
            resume: ryzen::ResumeDetector::new(),
            last_slow_tick: Instant::now() - SLOW_TICK,
            boost: boost::BoostGuard::new(),
            charge_mode: None,
            win_lock: None,
            rgb,
            gpu,
            gpu_info,
            autotune,
        })
    }

    fn apply_startup(&mut self) -> Result<()> {
        self.apply_power_behavior()?;
        let profile = self.state.active().clone();
        self.apply_profile(&profile)?;
        // Re-apply any persisted convenience-control settings so they
        // survive a daemon/reboot instead of resetting to hardware defaults.
        let settings = self.state.system_settings.clone();
        if let Some(pct) = settings.charge_limit_pct {
            if let Err(err) = self.charger.set_limit(pct) {
                warn!("charge limit: {err:#}");
            }
        }
        if !self.state.capabilities.kbd_zones.is_empty() {
            match &settings.keyboard {
                Some(l) => {
                    let l = l.clone();
                    let _ = self.apply_lighting(&l);
                }
                // First run with the RGB driver: remember what the firmware shows.
                None => {
                    self.state.system_settings.keyboard = self.lighting.read();
                    let _ = save_state_db(&self.db_path, &self.state);
                }
            }
        }
        if let Some(enabled) = settings.win_lock {
            let _ = lighting::apply_win_lock(enabled);
        }
        if !self.autotune.status.running {
            if let Err(err) = self.ryzen.apply(&settings.ryzen, false) {
                warn!("ryzen tuning: {err:#}");
            }
        }
        if let Some(enabled) = settings.cpu_boost_enabled {
            let _ = hwext::apply_cpu_boost(enabled);
        }
        if let Some(pct) = settings.kbd_backlight_pct {
            let _ = hwext::apply_kbd_backlight(pct);
        }
        if let Some(pct) = settings.screen_brightness_pct {
            let _ = hwext::apply_screen_brightness(pct);
        }
        if let Some(enabled) = settings.airplane_mode {
            let _ = hwext::apply_airplane_mode(enabled);
        }
        if let Some(watts) = settings.gpu_power_limit_w {
            let _ = hwext::apply_gpu_power_limit(watts);
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<()> {
        self.apply_power_behavior()?;
        let profile = self.state.active().clone();
        let raw = self.hw.read_temp_c().unwrap_or(0.0);
        self.temp_history.push_back(raw);
        while self.temp_history.len() > profile.tuning.moving_average_window.max(1) {
            self.temp_history.pop_front();
        }
        let avg = self.avg_temp();

        if profile.max_fan || profile.fan_mode == FanMode::Max {
            self.hw.set_max_fan(true)?;
            self.max_fan_active = true;
            self.applied_duty_pct = 100.0;
        } else {
            match profile.fan_mode {
                FanMode::Auto => {
                    self.hw.set_auto()?;
                    self.max_fan_active = false;
                    self.applied_duty_pct = 0.0;
                }
                FanMode::Manual => {
                    self.hw.set_max_fan(false)?;
                    self.max_fan_active = false;
                    self.apply_target(profile.manual_pct as f32, &profile)?;
                }
                FanMode::Curve => {
                    self.hw.set_max_fan(false)?;
                    self.max_fan_active = false;
                    let target = self.compute_curve_target(&profile, raw, avg);
                    self.apply_target(target, &profile)?;
                }
                FanMode::Max => unreachable!(),
            }
        }

        self.tick_count += 1;
        self.last_cpu_load_pct = self.cpu_load.sample();
        self.last_cpu_power_w = self.rapl.sample();
        let should_poll_gpu = self.gpu_last_poll
            .map(|t| t.elapsed() >= Duration::from_secs(2))
            .unwrap_or(true);
        if self.state.capabilities.supports_gpu && should_poll_gpu {
            self.gpu_cache = hwext::read_gpu_telemetry();
            self.gpu_last_poll = Some(Instant::now());
        }

        self.push_history(raw);

        // Power Saver turns CPU boost off; make sure leaving it turns it back on.
        let platform = self.hw.read_platform_mode();
        let slow = self.last_slow_tick.elapsed() >= SLOW_TICK;
        if self.boost.profile_changed(platform.as_deref()) || slow {
            self.boost.check(platform.as_deref());
        }

        if slow {
            self.last_slow_tick = Instant::now();
            if let Some(limit) = self.state.system_settings.charge_limit_pct {
                self.charger.enforce(limit);
            }
            self.refresh_wmi_status();
            self.gpu_info = self.gpu.info();
            if self.resume.resumed() {
                info!("resume detected: re-applying tuning");
                let tuning = self.active_tuning();
                if let Err(err) = self.ryzen.apply(&tuning, false) {
                    warn!("ryzen tuning after resume: {err:#}");
                }
            }
        }
        Ok(())
    }

    /// Saved tuning, or the auto-tune's test value while it runs.
    fn active_tuning(&self) -> RyzenTuning {
        let mut t = self.state.system_settings.ryzen.clone();
        if let (true, Some(v)) = (self.autotune.status.running, self.autotune.status.testing) {
            t.co_mode = CoMode::AllCore;
            t.co_all = v;
        }
        t
    }

    /// Pick and apply the next auto-tune value; returns what to stress.
    fn autotune_next_job(&mut self) -> Option<(i8, Vec<u32>, u32)> {
        let at = &mut self.autotune;
        if !at.status.running || at.busy || at.not_before.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        at.not_before = None;
        let Some(value) = autotune::next_value(at.status.best_pass, at.status.first_fail) else {
            self.autotune.finish(None);
            let before = self.autotune.before.clone();
            let _ = self.ryzen.apply(&before, true);
            return None;
        };
        at.busy = true;
        at.status.testing = Some(value);
        at.status.step_progress = 0.0;
        at.log(format!("Testing {value}…"));
        at.save(); // before applying: a freeze must find this on disk
        let tuning = self.active_tuning();
        let applied = self.ryzen.apply(&tuning, true);
        if applied.is_err() || !self.ryzen.co_accepted() {
            let why = self
                .ryzen
                .status
                .results
                .iter()
                .find(|r| r.item == "Curve Optimizer" && !r.ok)
                .map(|r| r.detail.clone())
                .or_else(|| applied.err().map(|e| format!("{e:#}")))
                .unwrap_or_else(|| "ryzenadj failed".into());
            self.autotune.busy = false;
            self.autotune.status.testing = None;
            self.autotune.finish(Some(format!("Can't continue: Curve Optimizer {why}")));
            let before = self.autotune.before.clone();
            let _ = self.ryzen.apply(&before, true);
            return None;
        }
        let secs = self.autotune.status.secs_per_core;
        Some((value, ryzen::core_cpus(), secs))
    }

    fn autotune_finish_step(&mut self, value: i8, passed: bool, why: &str) {
        self.autotune.busy = false;
        if why == "stopped" || !self.autotune.status.running {
            let before = self.autotune.before.clone();
            let _ = self.ryzen.apply(&before, true);
            return;
        }
        self.autotune.record(value, passed, why);
    }

    fn apply_lighting(&mut self, l: &KeyboardLighting) -> Result<()> {
        self.lighting.apply(l)?;
        if !l.effect.is_animated() {
            let _ = self.lighting.apply_lightbar(l);
        }
        self.rgb.set(Some(l.clone()));
        Ok(())
    }

    fn refresh_wmi_status(&mut self) {
        self.charge_mode = charge::read_hp_mode();
        if self.state.capabilities.supports_win_lock {
            self.win_lock = lighting::read_win_lock();
        }
    }

    fn avg_temp(&self) -> f32 {
        if self.temp_history.is_empty() {
            0.0
        } else {
            self.temp_history.iter().copied().sum::<f32>() / self.temp_history.len() as f32
        }
    }

    fn compute_curve_target(&self, profile: &Profile, raw: f32, avg: f32) -> f32 {
        let t = &profile.tuning;
        if raw >= t.critical_temp_c || avg >= t.critical_temp_c {
            return 100.0;
        }
        if self.applied_duty_pct <= 0.0 && avg < t.on_temp_c {
            return 0.0;
        }
        if self.applied_duty_pct > 0.0 && avg < t.off_temp_c {
            return 0.0;
        }

        let mut target = profile.curve.duty_for_temp(avg.clamp(45.0, 90.0));
        if target > 0.0 {
            target = target.max(t.min_spin_pct);
        }
        quantize_pct(target, t.levels)
    }

    fn apply_target(&mut self, target: f32, profile: &Profile) -> Result<()> {
        let t = &profile.tuning;
        let current = self.applied_duty_pct;
        let delta = target - current;
        if delta.abs() < 0.5 {
            return Ok(());
        }
        let next = if delta > 0.0 {
            current + delta.min(t.ramp_up_pct_per_tick)
        } else {
            current + delta.max(-t.ramp_down_pct_per_tick)
        };
        let applied = quantize_pct(next.clamp(0.0, 100.0), t.levels);
        if (applied - self.applied_duty_pct).abs() >= 0.5 {
            self.hw.set_manual_pct(applied)?;
            self.applied_duty_pct = applied;
        }
        Ok(())
    }

    fn apply_power_behavior(&mut self) -> Result<()> {
        let current = self.hw.read_power_source();
        if current == self.power_source {
            return Ok(());
        }
        self.power_source = current.clone();
        if !self.state.battery_behavior.enabled {
            return Ok(());
        }
        match current {
            PowerSource::Battery => {
                self.state.last_ac_profile = self.state.active_profile.clone();
                // Switch to Quiet profile on battery
                let fallback = self.state.profiles.iter()
                    .find(|p| p.name.to_lowercase() == "quiet")
                    .or_else(|| self.state.profiles.first())
                    .map(|p| p.clone());
                if let Some(mut profile) = fallback {
                    self.state.active_profile = profile.name.clone();
                    // Override platform mode with the selected battery mode
                    if let Some(battery_mode) = &self.state.battery_behavior.battery_mode {
                        profile.platform_mode = Some(battery_mode.clone());
                    }
                    self.apply_profile(&profile)?;
                }
                save_state_db(&self.db_path, &self.state)?;
            }
            PowerSource::AC => {
                if self.state.battery_behavior.restore_ac_profile {
                    let restore = self.state.last_ac_profile.clone();
                    if self.state.profile(&restore).is_some() {
                        self.state.active_profile = restore;
                    }
                }
                let profile = self.state.active().clone();
                self.apply_profile(&profile)?;
                save_state_db(&self.db_path, &self.state)?;
            }
            PowerSource::Unknown => {}
        }
        Ok(())
    }

    fn apply_profile(&mut self, profile: &Profile) -> Result<()> {
        let _ = self.hw.set_platform_mode(profile.platform_mode.as_deref());
        // The firmware rewrites the power limits when the profile changes.
        let tuning = self.active_tuning();
        if tuning.is_active() {
            if let Err(err) = self.ryzen.apply(&tuning, false) {
                warn!("ryzen tuning after profile change: {err:#}");
            }
        }
        // GPU MUX is a global, reboot-to-apply setting now (Graphics page);
        // the old per-profile `graphics_mode` field is no longer applied here.
        if profile.max_fan || profile.fan_mode == FanMode::Max {
            self.hw.set_max_fan(true)?;
            self.max_fan_active = true;
            self.applied_duty_pct = 100.0;
            return Ok(());
        }
        match profile.fan_mode {
            FanMode::Auto => {
                self.hw.set_auto()?;
                self.max_fan_active = false;
                self.applied_duty_pct = 0.0;
            }
            FanMode::Manual => {
                self.hw.set_max_fan(false)?;
                self.max_fan_active = false;
                self.hw.set_manual_pct(profile.manual_pct as f32)?;
                self.applied_duty_pct = profile.manual_pct as f32;
            }
            FanMode::Curve => {
                self.hw.set_max_fan(false)?;
                self.max_fan_active = false;
            }
            FanMode::Max => unreachable!(),
        }
        Ok(())
    }

    fn snapshot(&self) -> Snapshot {
        let battery = hwext::read_battery();
        Snapshot {
            state: self.state.clone(),
            live: LiveTelemetry {
                cpu_temp_c: self.hw.read_temp_c().unwrap_or(0.0),
                rpm: self.hw.read_rpm().unwrap_or(0),
                duty_pct: self.applied_duty_pct,
                avg_temp_c: self.avg_temp(),
                power_source: self.hw.read_power_source(),
                current_platform_mode: self.hw.read_platform_mode(),
                max_fan_active: self.max_fan_active,
                graphics_mode: self.hw.read_graphics_mode().or_else(|| self.graphics_mode.clone()),
                history: self.telemetry_history.iter().cloned().collect(),
                cpu_freq_mhz: hwext::read_cpu_freq_mhz(),
                cpu_load_pct: self.last_cpu_load_pct,
                cpu_power_w: self.last_cpu_power_w,
                gpu_temp_c: self.gpu_cache.as_ref().map(|g| g.temp_c),
                gpu_hotspot_c: self.gpu_cache.as_ref().and_then(|g| g.hotspot_c),
                gpu_power_w: self.gpu_cache.as_ref().map(|g| g.power_w),
                battery_pct: battery.map(|(pct, _)| pct),
                battery_health_pct: battery.and_then(|(_, health)| health),
                battery_status: hwext::read_battery_status(),
                battery_charge_mode: self.charge_mode.clone(),
                win_lock: self.win_lock,
                ryzen: self.ryzen.status.clone(),
                gpu: self.gpu_info.clone(),
                autotune: self.autotune.status.clone(),
            },
        }
    }

    fn push_history(&mut self, raw_temp: f32) {
        let rpm = self.hw.read_rpm().unwrap_or(0);
        self.telemetry_history.push_back(TelemetryPoint {
            ts: Utc::now(),
            temp_c: raw_temp,
            rpm,
            duty_pct: self.applied_duty_pct,
        });
        while self.telemetry_history.len() > 180 {
            self.telemetry_history.pop_front();
        }
    }

    fn handle(&mut self, req: Request) -> Response {
        let res = (|| -> Result<Snapshot> {
            match req {
                Request::GetSnapshot => {}
                Request::SetActiveProfile { name } => {
                    anyhow::ensure!(self.state.profile(&name).is_some(), "unknown profile");
                    self.state.active_profile = name.clone();
                    if self.hw.read_power_source() == PowerSource::AC {
                        self.state.last_ac_profile = name;
                    }
                    let p = self.state.active().clone();
                    self.apply_profile(&p)?;
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetPlatformMode { profile, mode } => {
                    let p = self.state.profile_mut(&profile).context("unknown profile")?;
                    p.platform_mode = mode.clone();
                    if self.state.active_profile == profile {
                        let _ = self.hw.set_platform_mode(mode.as_deref());
                    }
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetFanMode { profile, mode } => {
                    let p = self.state.profile_mut(&profile).context("unknown profile")?;
                    p.fan_mode = mode.clone();
                    if mode != FanMode::Max {
                        p.max_fan = false;
                    }
                    if self.state.active_profile == profile {
                        let p = self.state.active().clone();
                        self.apply_profile(&p)?;
                    }
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetManualDuty { profile, duty_pct } => {
                    let fan_mode = {
                        let p = self.state.profile_mut(&profile).context("unknown profile")?;
                        p.manual_pct = duty_pct.clamp(25, 100);
                        p.fan_mode
                    };
                    if self.state.active_profile == profile && fan_mode == FanMode::Manual {
                        let p = self.state.profile_mut(&profile).context("unknown profile")?;
                        self.hw.set_max_fan(false)?;
                        self.hw.set_manual_pct(p.manual_pct as f32)?;
                        self.applied_duty_pct = p.manual_pct as f32;
                    }
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetCurve { profile, mut curve } => {
                    curve.normalize();
                    let p = self.state.profile_mut(&profile).context("unknown profile")?;
                    p.curve = curve;
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetMaxFan { profile, enabled } => {
                    let p = self.state.profile_mut(&profile).context("unknown profile")?;
                    p.max_fan = enabled;
                    if self.state.active_profile == profile {
                        let p = self.state.active().clone();
                        self.apply_profile(&p)?;
                    }
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetGraphicsMode { mode, .. } => {
                    // Older clients: treat as the global GPU switch.
                    let key = match &mode {
                        Some(GraphicsMode::Hybrid) => "hybrid",
                        Some(GraphicsMode::Discrete) => "discrete",
                        Some(GraphicsMode::Optimus) => "optimus",
                        Some(GraphicsMode::Custom(v)) => v.as_str(),
                        None => "",
                    };
                    if let Some(m) = GpuMux::parse(key) {
                        self.gpu.set(m)?;
                        self.gpu_info = self.gpu.info();
                    }
                }
                Request::SetBatteryBehavior { enabled, battery_mode, restore_ac_profile } => {
                    self.state.battery_behavior.enabled = enabled;
                    self.state.battery_behavior.battery_mode = battery_mode;
                    self.state.battery_behavior.restore_ac_profile = restore_ac_profile;
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetChargeLimit { pct } => {
                    let pct = pct.clamp(50, 100);
                    self.charger.set_limit(pct)?;
                    if pct >= 100 {
                        self.charger.release();
                    }
                    self.state.system_settings.charge_limit_pct = Some(pct);
                    save_state_db(&self.db_path, &self.state)?;
                    self.refresh_wmi_status();
                }
                Request::SetCpuBoost { enabled } => {
                    hwext::apply_cpu_boost(enabled)?;
                    self.state.system_settings.cpu_boost_enabled = Some(enabled);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetKeyboardBacklight { pct } => {
                    if self.state.capabilities.kbd_zones.is_empty() {
                        hwext::apply_kbd_backlight(pct)?;
                        self.state.system_settings.kbd_backlight_pct = Some(pct);
                    } else {
                        let zones = self.state.capabilities.kbd_zones.len();
                        let mut l = self
                            .state
                            .system_settings
                            .keyboard
                            .clone()
                            .unwrap_or_else(|| KeyboardLighting::omen_red(zones));
                        l.brightness_pct = pct.min(100);
                        self.apply_lighting(&l)?;
                        self.state.system_settings.keyboard = Some(l);
                    }
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetKeyboardLighting { mut lighting } => {
                    let zones = self.state.capabilities.kbd_zones.len().max(1);
                    lighting.zones.truncate(zones);
                    lighting.brightness_pct = lighting.brightness_pct.min(100);
                    lighting.speed = lighting.speed.clamp(1, 10);
                    self.apply_lighting(&lighting)?;
                    self.state.system_settings.keyboard = Some(lighting);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetWinLock { enabled } => {
                    lighting::apply_win_lock(enabled)?;
                    self.win_lock = Some(enabled);
                    self.state.system_settings.win_lock = Some(enabled);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::StartAutotune { secs_per_core } => {
                    anyhow::ensure!(self.ryzen.status.available, "Ryzen tuning unavailable");
                    anyhow::ensure!(!self.autotune.status.running, "auto-tune is already running");
                    anyhow::ensure!(self.ryzen.status.co_supported != Some(false), "the CPU firmware refuses Curve Optimizer writes");
                    self.ryzen.clear_hold();
                    let before = self.state.system_settings.ryzen.clone();
                    self.autotune.start(secs_per_core, self.ryzen.cores, before);
                }
                Request::StopAutotune => {
                    if self.autotune.status.running {
                        self.autotune.stop();
                        if !self.autotune.busy {
                            let before = self.autotune.before.clone();
                            let _ = self.ryzen.apply(&before, true);
                        }
                    }
                }
                Request::ApplyAutotune => {
                    let rec = self.autotune.status.recommended.context("no auto-tune result yet")?;
                    let mut t = self.state.system_settings.ryzen.clone();
                    t.co_mode = CoMode::AllCore;
                    t.co_all = rec;
                    self.state.system_settings.ryzen = t.clone();
                    save_state_db(&self.db_path, &self.state)?;
                    self.ryzen.apply(&t, true)?;
                    self.autotune.log(format!("Applied {rec} as your all-core Curve Optimizer"));
                    self.autotune.save();
                }
                Request::SetRyzenTuning { mut tuning } => {
                    anyhow::ensure!(!self.autotune.status.running, "stop the auto-tune first");
                    anyhow::ensure!(
                        self.ryzen.status.available,
                        "Ryzen tuning unavailable: {}",
                        self.ryzen.status.unavailable_reason.clone().unwrap_or_default()
                    );
                    anyhow::ensure!(
                        !self.ryzen.status.held_after_crash,
                        "tuning is on hold after an unclean shutdown; re-enable it first"
                    );
                    ryzen::clamp_tuning(&mut tuning, self.ryzen.cores);
                    // Save first: if these values freeze the machine, the
                    // crash hold keeps them from being applied at next boot.
                    self.state.system_settings.ryzen = tuning.clone();
                    save_state_db(&self.db_path, &self.state)?;
                    self.ryzen.apply(&tuning, true)?;
                }
                Request::SetGpuMux { mode } => {
                    self.gpu.set(mode)?;
                    self.gpu_info = self.gpu.info();
                }
                Request::ResumeRyzenTuning => {
                    let tuning = self.state.system_settings.ryzen.clone();
                    self.ryzen.resume_after_crash(&tuning)?;
                }
                Request::SetScreenBrightness { pct } => {
                    hwext::apply_screen_brightness(pct)?;
                    self.state.system_settings.screen_brightness_pct = Some(pct);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetAirplaneMode { enabled } => {
                    hwext::apply_airplane_mode(enabled)?;
                    self.state.system_settings.airplane_mode = Some(enabled);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::SetGpuPowerLimit { watts } => {
                    hwext::apply_gpu_power_limit(watts)?;
                    self.state.system_settings.gpu_power_limit_w = Some(watts);
                    save_state_db(&self.db_path, &self.state)?;
                }
                Request::Reload => {
                    self.state = load_or_init_db(&self.db_path, &self.hw)?;
                    fill_runtime_caps(&mut self.state.capabilities, &self.lighting, &self.charger, &self.ryzen);
                }
            }
            Ok(self.snapshot())
        })();

        match res {
            Ok(s) => Response::Snapshot(s),
            Err(err) => Response::Error {
                message: format!("{err:#}"),
            },
        }
    }
}

#[derive(Clone)]
struct Hardware {
    caps: Capabilities,
    pwm_enable: Option<PathBuf>,
    pwm: Option<PathBuf>,
    rpm: Option<PathBuf>,
    temp: Option<PathBuf>,
    platform_profile: Option<PathBuf>,
    graphics_mode: Option<PathBuf>,
    max_fan: Option<PathBuf>,
    power_online: Option<PathBuf>,
}

impl Hardware {
    fn detect() -> Self {
        let hwmon = detect_hwmon();
        let temp = detect_temp();
        let platform_profile = PathBuf::from("/sys/firmware/acpi/platform_profile");
        let platform_choices = PathBuf::from("/sys/firmware/acpi/platform_profile_choices");
        let graphics_mode = PathBuf::from("/sys/devices/platform/hp-wmi/graphics_mode");
        let graphics_modes_path = PathBuf::from("/sys/devices/platform/hp-wmi/graphics_modes");
        let max_fan = PathBuf::from("/sys/devices/platform/hp-wmi/fan_speed_max");
        let board_name = fs::read_to_string("/sys/class/dmi/id/product_name")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HP Omen".into());
        let board_id = fs::read_to_string("/sys/class/dmi/id/board_name")
            .ok()
            .map(|s| s.trim().to_string());
        let platform_modes = if let Ok(text) = fs::read_to_string(&platform_choices) {
            text.split_whitespace()
                .map(|t| t.trim_matches(['[', ']']))
                .filter(|s| !s.is_empty())
                .map(PlatformMode::new)
                .collect()
        } else {
            vec![]
        };
        let graphics_modes = if let Ok(text) = fs::read_to_string(&graphics_modes_path) {
            parse_graphics_modes(&text)
        } else {
            vec![]
        };
        let caps = Capabilities {
            board_name,
            board_id,
            platform_modes,
            graphics_modes: graphics_modes.clone(),
            // hp-wmi has no separate attribute: pwm1_enable=0 is full speed.
            supports_max_fan: max_fan.exists() || hwmon.as_ref().is_some_and(|h| h.join("pwm1_enable").exists()),
            supports_graphics_mode: graphics_mode.exists(),
            pwm_path: hwmon.as_ref().map(|h| h.join("pwm1").display().to_string()),
            rpm_path: hwmon.as_ref().map(|h| h.join("fan1_input").display().to_string()),
            temp_path: temp.as_ref().map(|p| p.display().to_string()),
            supports_cpu_power: false,
            supports_gpu: false,
            gpu_power_range_w: None,
            supports_charge_limit: false,
            supports_cpu_boost: false,
            supports_kbd_backlight: false,
            supports_screen_brightness: false,
            supports_airplane_mode: false,
            charge_limit_backend: None,
            kbd_zones: vec![],
            lightbar_zones: 0,
            supports_win_lock: false,
            cpu_cores: 0,
        };
        let power_online = detect_power();
        Self {
            caps,
            pwm_enable: hwmon.as_ref().map(|h| h.join("pwm1_enable")).filter(|p| p.exists()),
            pwm: hwmon.as_ref().map(|h| h.join("pwm1")).filter(|p| p.exists()),
            rpm: hwmon.as_ref().map(|h| h.join("fan1_input")).filter(|p| p.exists()),
            temp,
            platform_profile: platform_profile.exists().then_some(platform_profile),
            graphics_mode: graphics_mode.exists().then_some(graphics_mode),
            max_fan: max_fan.exists().then_some(max_fan),
            power_online,
        }
    }

    fn read_temp_c(&self) -> Option<f32> {
        let s = fs::read_to_string(self.temp.as_ref()?).ok()?;
        let v = s.trim().parse::<f32>().ok()?;
        Some(if v > 1000.0 { v / 1000.0 } else { v })
    }

    fn read_rpm(&self) -> Option<u32> {
        fs::read_to_string(self.rpm.as_ref()?).ok()?.trim().parse().ok()
    }

    fn read_power_source(&self) -> PowerSource {
        match &self.power_online {
            Some(p) => match fs::read_to_string(p) {
                Ok(v) if v.trim() == "1" => PowerSource::AC,
                Ok(v) if v.trim() == "0" => PowerSource::Battery,
                _ => PowerSource::Unknown,
            },
            None => PowerSource::Unknown,
        }
    }

    fn set_auto(&self) -> Result<()> {
        if let Some(p) = &self.pwm_enable {
            fs::write(p, b"2")?;
        }
        Ok(())
    }

    fn set_manual_pct(&self, pct: f32) -> Result<()> {
        let _ = self.set_max_fan(false);
        if let Some(p) = &self.pwm_enable {
            fs::write(p, b"1")?;
        }
        if let Some(p) = &self.pwm {
            let pwm = ((pct.clamp(0.0, 100.0) / 100.0) * 255.0).round() as u8;
            fs::write(p, pwm.to_string())?;
        }
        Ok(())
    }

    fn set_max_fan(&self, enabled: bool) -> Result<()> {
        if let Some(p) = &self.max_fan {
            fs::write(p, if enabled { "0" } else { "1" })?;
        } else if enabled {
            // Leaving max needs no write here: the caller switches to
            // manual (1) or auto (2) right after.
            if let Some(p) = &self.pwm_enable {
                fs::write(p, b"0")?;
            }
        }
        Ok(())
    }

    fn read_platform_mode(&self) -> Option<String> {
        fs::read_to_string(self.platform_profile.as_ref()?)
            .ok()
            .map(|s| s.trim().to_string())
    }

    fn set_platform_mode(&self, mode: Option<&str>) -> Result<()> {
        let Some(mode) = mode else { return Ok(()); };
        let Some(path) = &self.platform_profile else { return Ok(()); };
        let supported = |m: &str| self.caps.platform_modes.iter().any(|p| p.key == m);
        // The Eco profile has different names per board: Omen-path boards
        // (e.g. 8A44) offer "cool", Victus-S ones "low-power", Victus "quiet".
        let mode = if supported(mode) {
            mode
        } else {
            match mode {
                "low-power" | "cool" | "quiet" => ["low-power", "cool", "quiet"]
                    .into_iter()
                    .find(|m| supported(m))
                    .unwrap_or(mode),
                _ => mode,
            }
        };
        anyhow::ensure!(supported(mode), "platform profile '{mode}' not supported on this machine");
        if self.read_platform_mode().as_deref() == Some(mode) {
            return Ok(());
        }
        fs::write(path, mode)?;
        Ok(())
    }


    fn read_graphics_mode(&self) -> Option<GraphicsMode> {
        let raw = fs::read_to_string(self.graphics_mode.as_ref()?).ok()?;
        Some(match raw.trim() {
            "hybrid" => GraphicsMode::Hybrid,
            "discrete" => GraphicsMode::Discrete,
            "optimus" => GraphicsMode::Optimus,
            other => GraphicsMode::Custom(other.to_string()),
        })
    }
}

/// Capabilities that depend on this boot (loaded modules, installed tools),
/// never on the database. Called at startup and after `Reload`.
fn fill_runtime_caps(
    caps: &mut Capabilities,
    lighting: &lighting::Lighting,
    charger: &charge::ChargeLimiter,
    ryzen: &ryzen::Ryzen,
) {
    caps.supports_cpu_power = hwext::RaplTracker::new().supported();
    caps.supports_gpu = hwext::read_gpu_telemetry().is_some();
    caps.gpu_power_range_w = hwext::read_gpu_power_limit_range();
    caps.charge_limit_backend = charger.backend;
    caps.supports_charge_limit = charger.backend.is_some();
    caps.supports_cpu_boost = hwext::cpu_boost_path().is_some();
    caps.kbd_zones = lighting.zone_names();
    caps.lightbar_zones = lighting.lightbar_zones();
    // The RGB card replaces the plain backlight slider when zones exist.
    caps.supports_kbd_backlight = caps.kbd_zones.is_empty() && hwext::kbd_backlight_path().is_some();
    caps.supports_win_lock = lighting::Lighting::supports_win_lock();
    caps.supports_screen_brightness = hwext::backlight_path().is_some();
    caps.supports_airplane_mode = hwext::read_airplane_mode().is_some();
    caps.cpu_cores = ryzen.cores;
}

fn parse_graphics_modes(text: &str) -> Vec<GraphicsMode> {
    let mut out = Vec::new();
    for token in text.split_whitespace() {
        let t = token.trim_matches(['[', ']']);
        let m = match t {
            "hybrid" => GraphicsMode::Hybrid,
            "discrete" => GraphicsMode::Discrete,
            "optimus" => GraphicsMode::Optimus,
            other => GraphicsMode::Custom(other.to_string()),
        };
        if !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

fn detect_hwmon() -> Option<PathBuf> {
    let base = Path::new("/sys/devices/platform/hp-wmi/hwmon");
    fs::read_dir(base)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.join("pwm1").exists())
}

fn detect_temp() -> Option<PathBuf> {
    let base = Path::new("/sys/class/hwmon");
    for entry in fs::read_dir(base).ok()?.flatten() {
        let hw = entry.path();
        let name = fs::read_to_string(hw.join("name")).unwrap_or_default();
        if ["k10temp", "coretemp", "zenpower"].contains(&name.trim()) {
            for i in 1..=10 {
                let p = hw.join(format!("temp{}_input", i));
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    let fallback = PathBuf::from("/sys/class/thermal/thermal_zone0/temp");
    fallback.exists().then_some(fallback)
}

fn detect_power() -> Option<PathBuf> {
    for entry in fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = entry.path();
        if fs::read_to_string(p.join("type")).ok()?.trim() == "Mains" {
            let online = p.join("online");
            if online.exists() {
                return Some(online);
            }
        }
    }
    None
}

fn load_or_init_db(path: &Path, hw: &Hardware) -> Result<AppState> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS app_state (id INTEGER PRIMARY KEY CHECK(id=1), json TEXT NOT NULL)",
        [],
    )?;
    let json: Option<String> = conn
        .query_row("SELECT json FROM app_state WHERE id=1", [], |r| r.get(0))
        .ok();
    if let Some(json) = json {
        let mut state: AppState = serde_json::from_str(&json)?;
        state.capabilities = hw.caps.clone();
        return Ok(state);
    }
    let state = AppState::default_with_caps(hw.caps.clone());
    save_state_db(path, &state)?;
    Ok(state)
}

fn save_state_db(path: &Path, state: &AppState) -> Result<()> {
    let conn = Connection::open(path)?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS app_state (id INTEGER PRIMARY KEY CHECK(id=1), json TEXT NOT NULL)",
        [],
    )?;
    let json = serde_json::to_string_pretty(state)?;
    conn.execute(
        "INSERT INTO app_state(id, json) VALUES(1, ?1) ON CONFLICT(id) DO UPDATE SET json=excluded.json",
        params![json],
    )?;
    Ok(())
}
