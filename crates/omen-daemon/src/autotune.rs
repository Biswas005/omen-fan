//! Curve Optimizer auto-tune: finds the most negative all-core offset that
//! survives a per-core stress test, then suggests it with a safety margin.
//!
//! Search: -5, -10, -15 … until a value fails (or -30), then try 2 steps
//! more negative than the last pass while that is still above the first
//! failure. Each value is tested on every physical core in turn with
//! single-threaded, stop-start load (where undervolts usually fail), using
//! `omen-daemon --stress` pinned to the core with `taskset`; the stress run
//! computes everything twice and fails on any mismatch.
//!
//! A test value can also freeze the laptop. The state is saved to disk
//! before every value, so after the reboot the daemon records that value as
//! unstable and carries on with a less aggressive one.

use omen_core::{AutotuneStatus, RyzenTuning, AUTOTUNE_MARGIN, CO_MIN};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};

pub const STATE: &str = "/var/lib/omen-fand/autotune.json";
const COARSE_STEP: i8 = 5;
const FINE_STEP: i8 = 2;

/// Next value to test, or `None` when the search is over.
pub fn next_value(best_pass: Option<i8>, first_fail: Option<i8>) -> Option<i8> {
    match (best_pass, first_fail) {
        (None, None) => Some(-COARSE_STEP),
        (None, Some(_)) => None,
        (Some(p), None) => (p > CO_MIN).then(|| (p - COARSE_STEP).max(CO_MIN)),
        (Some(p), Some(f)) => {
            let c = p - FINE_STEP;
            (c > f).then_some(c)
        }
    }
}

pub fn recommended(best_pass: Option<i8>) -> Option<i8> {
    best_pass.map(|b| (b + AUTOTUNE_MARGIN).min(0))
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    status: AutotuneStatus,
    /// Tuning in effect before the auto-tune started (restored afterwards).
    before: RyzenTuning,
}

pub struct Autotune {
    pub status: AutotuneStatus,
    pub before: RyzenTuning,
    /// A value is being stressed right now (not persisted).
    pub busy: bool,
    /// Don't start the next value before this (settle time after a crash).
    pub not_before: Option<Instant>,
}

impl Autotune {
    /// Load saved state. If a run was in progress, the previous boot ended
    /// while `testing` was applied: that value froze the machine.
    pub fn load() -> (Self, bool) {
        let saved: Saved = fs::read_to_string(STATE).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut me = Self { status: saved.status, before: saved.before, busy: false, not_before: None };
        let mut crashed = false;
        if me.status.running {
            if let Some(v) = me.status.testing.take() {
                crashed = true;
                me.record(v, false, "the laptop froze or reset");
                me.not_before = Some(Instant::now() + Duration::from_secs(90));
                me.log("Resuming in 90 seconds (stop it now if you'd rather not)");
            }
        }
        (me, crashed)
    }

    pub fn save(&self) {
        let saved = Saved { status: self.status.clone(), before: self.before.clone() };
        if let Some(dir) = Path::new(STATE).parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&saved) {
            // Written before each value is applied, so make it durable.
            if let Ok(mut f) = fs::File::create(STATE) {
                use std::io::Write;
                let _ = f.write_all(json.as_bytes());
                let _ = f.sync_all();
            }
        }
    }

    pub fn log(&mut self, line: impl Into<String>) {
        let ts = chrono::Local::now().format("%H:%M");
        self.status.log.push(format!("{ts}  {}", line.into()));
        let n = self.status.log.len();
        if n > 40 {
            self.status.log.drain(..n - 40);
        }
    }

    pub fn start(&mut self, secs_per_core: u32, cores: u8, before: RyzenTuning) {
        self.status = AutotuneStatus {
            running: true,
            secs_per_core: secs_per_core.clamp(20, 3600),
            cores,
            ..Default::default()
        };
        self.before = before;
        self.busy = false;
        self.not_before = None;
        self.log(format!("Started: {} s per core on {cores} cores", self.status.secs_per_core));
        self.save();
    }

    pub fn record(&mut self, value: i8, passed: bool, why: &str) {
        self.status.testing = None;
        self.status.step_progress = 0.0;
        if passed {
            self.status.best_pass = Some(self.status.best_pass.map_or(value, |b| b.min(value)));
            self.log(format!("{value}: stable on every core"));
        } else {
            self.status.first_fail = Some(self.status.first_fail.map_or(value, |f| f.max(value)));
            self.log(format!("{value}: unstable ({why})"));
        }
        self.save();
    }

    pub fn finish(&mut self, note: Option<String>) {
        self.status.running = false;
        self.status.finished = true;
        self.status.testing = None;
        self.status.recommended = recommended(self.status.best_pass);
        if let Some(n) = note {
            self.log(n);
        }
        match (self.status.best_pass, self.status.recommended) {
            (Some(b), Some(r)) => self.log(format!("Done: stable down to {b}. Recommended {r} (with {AUTOTUNE_MARGIN} steps of margin)")),
            _ => self.log("Done: no stable negative offset found"),
        }
        self.save();
    }

    pub fn stop(&mut self) {
        self.status.running = false;
        self.status.testing = None;
        self.log("Stopped");
        self.save();
    }
}

/// Start a stress run pinned to logical CPU `cpu`.
pub fn spawn_stress(cpu: u32, secs: u32) -> std::io::Result<Child> {
    let exe = std::env::current_exe()?;
    Command::new("taskset")
        .arg("-c")
        .arg(cpu.to_string())
        .arg(exe)
        .arg("--stress")
        .arg(secs.to_string())
        .spawn()
}

/// `omen-daemon --stress SECS`: stop-start single-threaded load that checks
/// its own results. Exit code 0 = clean, 3 = a computation came out wrong.
pub fn stress_main(secs: u64) -> i32 {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut rng = Instant::now().elapsed().as_nanos() as u64 ^ (std::process::id() as u64) << 17 ^ 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut buf = vec![0u64; 1 << 18]; // 2 MiB: spills out of L2
    let mut seed = 1u64;
    while Instant::now() < deadline {
        let burst = Duration::from_millis(300 + next() % 2700);
        let end = Instant::now() + burst;
        while Instant::now() < end {
            let a = workload(&mut buf, seed);
            let b = workload(&mut buf, seed);
            if a != b {
                eprintln!("omen-daemon stress: mismatch {a:#x} != {b:#x} (seed {seed})");
                return 3;
            }
            seed = seed.wrapping_add(1);
        }
        std::thread::sleep(Duration::from_millis(30 + next() % 570));
    }
    0
}

/// Deterministic integer + floating-point mix; any difference between two
/// runs with the same seed means the core miscalculated.
fn workload(buf: &mut [u64], seed: u64) -> u64 {
    let mut x = seed ^ 0xD1B5_4A32_D192_ED03;
    for v in buf.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *v = x;
    }
    let mut acc = seed;
    for (i, v) in buf.iter().enumerate() {
        let f = ((*v >> 11) as f64).sqrt().mul_add(1.000_000_119, (i as f64).ln_1p()).sin();
        acc = acc.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23) ^ *v ^ f.to_bits();
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk the search against a CPU whose real limit is `limit`.
    fn simulate(limit: i8) -> Option<i8> {
        let (mut p, mut f) = (None, None);
        let mut steps = 0;
        while let Some(v) = next_value(p, f) {
            steps += 1;
            assert!(steps < 20);
            if v >= limit {
                p = Some(p.map_or(v, |b: i8| b.min(v)));
            } else {
                f = Some(f.map_or(v, |x: i8| x.max(v)));
            }
        }
        p
    }

    #[test]
    fn search_finds_the_limit_within_two_steps() {
        assert_eq!(simulate(-17), Some(-17));
        assert_eq!(simulate(-19), Some(-19));
        assert_eq!(simulate(-16), Some(-15));
        assert_eq!(simulate(-30), Some(-30));
        assert_eq!(simulate(-3), None);
        assert_eq!(simulate(-5), Some(-5));
    }

    #[test]
    fn recommendation_adds_margin() {
        assert_eq!(recommended(Some(-17)), Some(-15));
        assert_eq!(recommended(Some(-1)), Some(0));
        assert_eq!(recommended(None), None);
    }

    #[test]
    fn workload_is_deterministic() {
        let mut buf = vec![0u64; 4096];
        assert_eq!(workload(&mut buf, 7), workload(&mut buf, 7));
        assert_ne!(workload(&mut buf, 7), workload(&mut buf, 8));
    }
}
