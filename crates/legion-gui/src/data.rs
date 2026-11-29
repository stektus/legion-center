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
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    /// `None` when the CPU's reasons could not be read at all.
    pub limited_by: Option<String>,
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
            "limited_by" => m.limited_by = Some(v.to_string()),
            "thermal_trip_c" => m.thermal_trip_c = v.parse().ok(),
            "fan" => m.fan = v.to_string(),
            _ => {}
        }
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    // A timestamp from the future (the clock was set back) is not live either.
    (updated <= now + 1 && now - updated.min(now) <= STALE_AFTER_S).then_some(m)
}

#[derive(Debug, Clone)]
pub enum Gpu {
    Absent,
    /// Sleeping. Deliberately not woken just to be looked at.
    Asleep,
    Awake(gpu::GpuStatus),
    /// Awake, but no figures yet: why, in a few words.
    Unknown(&'static str),
}

/// The last answer from `nvidia-smi`: `None` until the first one arrives,
/// then `Some(None)` when it gave nothing.
pub type GpuCache = Arc<Mutex<Option<Option<gpu::GpuStatus>>>>;

/// Asks `nvidia-smi` every two seconds in a thread of its own, so a slow or
/// hung call never stalls the window. It asks only while the GPU is already
/// awake, as everywhere else.
pub fn watch_gpu() -> GpuCache {
    let cache: GpuCache = Arc::new(Mutex::new(None));
    let shared = Arc::clone(&cache);
    std::thread::spawn(move || loop {
        let answer = if gpu::is_awake() { gpu::status() } else { None };
        if let Ok(mut c) = shared.lock() {
            *c = Some(answer);
        }
        std::thread::sleep(Duration::from_secs(2));
    });
    cache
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

/// Reads the current state. Everything here is a quick sysfs read; the GPU's
/// figures come from the cache [`watch_gpu`] keeps.
pub fn read_live(gpu_cache: &GpuCache) -> Live {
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
        Some("active") => match gpu_cache.lock().ok().and_then(|c| c.clone()) {
            None => Gpu::Unknown("asking…"),
            Some(None) => Gpu::Unknown("awake, but nvidia-smi did not answer"),
            Some(Some(s)) => Gpu::Awake(s),
        },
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
///
/// Power and temperature limits always count. The top turbo ratio and the
/// electrical (current) limit are different: in a light load a single core
/// bursts to its top bin and meets exactly those, every few hundred
/// milliseconds. That is the chip boosting as far as it goes, not something
/// holding it back, and calling it "held back" at 26 W of a 90 W limit reads as
/// a fault. They are named only when the package is genuinely busy — above half
/// of the sustained limit.
pub fn explain_limit(raw: &str, package_w: Option<f64>, pl1_w: Option<f64>) -> String {
    let busy = match (package_w, pl1_w) {
        (Some(w), Some(l)) if l > 0.0 => w >= 0.5 * l,
        // Without a measurement, do not guess that it is idle.
        _ => true,
    };
    let mut parts: Vec<&str> = Vec::new();
    let mut at_top_clock = false;
    for r in raw.split(", ").filter(|r| !r.trim().is_empty()) {
        let p = if r.starts_with("PL1") {
            "the sustained power limit"
        } else if r.starts_with("PL2") {
            "the burst power limit"
        } else if r == "thermal" || r == "PROCHOT" {
            "temperature"
        } else if r.starts_with("max turbo")
            || r.starts_with("turbo transition")
            || (!busy && (r.starts_with("electrical") || r.starts_with("VR")))
        {
            at_top_clock = true;
            continue;
        } else if r.starts_with("electrical") {
            "its electrical limit"
        } else if r.starts_with("VR") {
            "its power delivery"
        } else {
            r
        };
        if !parts.contains(&p) {
            parts.push(p);
        }
    }
    if !parts.is_empty() {
        format!("Held back by {}", parts.join(" and "))
    } else if at_top_clock {
        "Nothing is holding the CPU back — it boosts to its top clock".into()
    } else {
        "Nothing is holding the CPU back".into()
    }
}

#[cfg(test)]
mod tests {
    use super::explain_limit;

    const IDLE: Option<f64> = Some(26.0);
    const BUSY: Option<f64> = Some(88.0);
    const PL1: Option<f64> = Some(90.0);

    #[test]
    fn top_turbo_alone_is_not_a_limit() {
        assert!(explain_limit("max turbo ratio", BUSY, PL1).starts_with("Nothing is holding"));
        assert!(explain_limit("", IDLE, PL1).starts_with("Nothing is holding"));
    }

    #[test]
    fn electrical_limit_counts_only_under_load() {
        let raw = "electrical design point / ICCmax";
        assert!(explain_limit(raw, IDLE, PL1).starts_with("Nothing is holding"));
        assert_eq!(
            explain_limit(raw, BUSY, PL1),
            "Held back by its electrical limit"
        );
    }

    #[test]
    fn power_and_heat_always_count() {
        assert_eq!(
            explain_limit("PL1 (sustained power limit), max turbo ratio", IDLE, PL1),
            "Held back by the sustained power limit"
        );
        assert_eq!(
            explain_limit("thermal, PL2/PL3 (short power limit)", BUSY, PL1),
            "Held back by temperature and the burst power limit"
        );
    }
}
