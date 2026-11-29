//! Everything the window shows, gathered without root.
//!
//! What an ordinary user can read comes straight from sysfs through
//! `legion-hal`. What only root can measure — package power, average clock,
//! the reason the CPU is held back — comes from the file legiond writes while
//! this window is open. If that file is missing or stale, the window says so
//! instead of showing old numbers as if they were live.

use legion_config::Config;
use legion_hal::battery::{self, Battery};
use legion_hal::{cpu, dmi::Dmi, fans, gpu, profile::Profiles, rapl, thermal};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATE_FILE: &str = "/run/legion-center/state";

/// The configuration file the window reads. `LEGION_CENTER_CONFIG` points it
/// elsewhere, to preview a configuration without installing it; applying
/// always goes through `legionc`, which writes the real one.
pub fn config_path() -> String {
    std::env::var("LEGION_CENTER_CONFIG")
        .unwrap_or_else(|_| legion_config::DEFAULT_PATH.to_string())
}
/// legiond writes every 2 s; anything older than this is not live.
const STALE_AFTER_S: u64 = 6;

/// Facts that do not change while the window is open.
#[derive(Debug, Clone)]
pub struct Machine {
    pub model: String,
    pub cpu: String,
    pub config: Option<Config>,
}

impl Machine {
    pub fn read() -> Self {
        let d = Dmi::read();
        let model = match (d.product_version, d.product_name) {
            (Some(v), Some(n)) => format!("{v} ({n})"),
            (Some(v), None) => v,
            (None, Some(n)) => n,
            _ => "Unknown machine".into(),
        };
        let cpu = cpu::model_name()
            .map(|m| m.replace("(R)", "").replace("(TM)", "").replace("  ", " "))
            .unwrap_or_else(|| "Unknown CPU".into());
        Self {
            model,
            cpu,
            config: Config::load(config_path()).ok(),
        }
    }
}

/// Measurements only the daemon can take.
#[derive(Debug, Clone, Default)]
pub struct Measured {
    pub package_w: Option<f64>,
    pub avg_mhz: Option<f64>,
    pub limited_by: String,
    pub thermal_trip_c: Option<u32>,
    pub fan: String,
}

pub fn read_measured() -> Option<Measured> {
    let text = std::fs::read_to_string(STATE_FILE).ok()?;
    let mut m = Measured::default();
    let mut updated = 0u64;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k {
            "updated" => updated = v.parse().unwrap_or(0),
            "package_w" => m.package_w = v.parse().ok(),
            "avg_mhz" => m.avg_mhz = v.parse().ok(),
            "limited_by" => m.limited_by = v.to_string(),
            "thermal_trip_c" => m.thermal_trip_c = v.parse().ok(),
            "fan" => m.fan = v.to_string(),
            _ => {}
        }
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    (now.saturating_sub(updated) <= STALE_AFTER_S).then_some(m)
}

#[derive(Debug, Clone)]
pub enum Gpu {
    Absent,
    /// Sleeping. Deliberately not woken just to be looked at.
    Asleep,
    Awake(gpu::GpuStatus),
    /// Awake, but nvidia-smi gave no answer.
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Live {
    pub mode: String,
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub cpu_temp: Option<f64>,
    /// (rpm, target) per fan; target 0 is firmware auto.
    pub fans: Vec<(Option<u64>, Option<u64>)>,
    pub fan_max: Option<u64>,
    pub gpu: Gpu,
    pub battery: Option<Battery>,
    pub measured: Option<Measured>,
    pub daemon_running: bool,
}

/// Whether a legiond process exists, regardless of whether it shares data.
pub fn daemon_running() -> bool {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            std::fs::read_to_string(e.path().join("comm"))
                .map(|c| c.trim() == "legiond")
                .unwrap_or(false)
        })
}

/// Reads the current state. The GPU is asked only when `ask_gpu` is set, so
/// the caller can query it less often than everything else.
pub fn read_live(ask_gpu: bool, previous_gpu: &Gpu) -> Live {
    let profiles = Profiles::read();
    let mode = profiles
        .class_active
        .or(profiles.active)
        .unwrap_or_else(|| "unknown".into());

    let zones = rapl::zones();
    let zone = rapl::binding_package_zone(&zones);
    let pl = |name: &str| {
        zone.and_then(|z| z.constraint(name))
            .and_then(|c| c.watts())
    };

    let fan_list = fans::fans();
    let gpu = match gpu::runtime_status().as_deref() {
        None => Gpu::Absent,
        Some("active") if ask_gpu => gpu::status().map_or(Gpu::Unknown, Gpu::Awake),
        Some("active") => previous_gpu.clone(),
        Some(_) => Gpu::Asleep,
    };

    Live {
        mode,
        pl1_w: pl("long_term"),
        pl2_w: pl("short_term"),
        cpu_temp: thermal::package_temp_c(),
        fan_max: fan_list.iter().filter_map(|f| f.max).max(),
        fans: fan_list.iter().map(|f| (f.rpm, f.target)).collect(),
        gpu,
        battery: battery::battery(),
        measured: read_measured(),
        daemon_running: daemon_running(),
    }
}

/// The silicon's reason for holding back, said the way a person would.
pub fn explain_limit(raw: &str) -> String {
    if raw.trim().is_empty() {
        return "Nothing is holding the CPU back".into();
    }
    let mut parts = Vec::new();
    for r in raw.split(", ") {
        let p = if r.starts_with("PL1") {
            "the sustained power limit"
        } else if r.starts_with("PL2") {
            "the burst power limit"
        } else if r == "thermal" || r == "PROCHOT" {
            "temperature"
        } else if r.starts_with("max turbo") {
            "its maximum turbo clock"
        } else if r.starts_with("electrical") {
            "its electrical limit"
        } else {
            r
        };
        if !parts.contains(&p) {
            parts.push(p);
        }
    }
    format!("Held back by {}", parts.join(" and "))
}
