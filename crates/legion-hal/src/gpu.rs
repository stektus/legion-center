//! NVIDIA GPU telemetry.
//!
//! The proprietary driver has no hwmon node, so this asks `nvidia-smi`. That
//! wakes a sleeping GPU, which on a laptop costs battery and heat, so nothing
//! is queried unless the PCI runtime status already says `active`. A sleeping
//! GPU is reported as asleep, and is by definition cool and idle.
//!
//! Its power ceiling is not ours to set: on these machines the driver reports
//! "Requested Power Limit: N/A" and the firmware's GPU knobs only move in the
//! custom profile, which itself costs the GPU 20 W (measured 20.11.2026).

use crate::sysfs::{entries, opt_str};
use std::path::PathBuf;
use std::process::Command;

const PCI: &str = "/sys/bus/pci/devices";
const NVIDIA_VENDOR: &str = "0x10de";
const DISPLAY_CLASS_PREFIX: &str = "0x03";

/// The discrete NVIDIA display device, if present.
pub fn nvidia_device() -> Option<PathBuf> {
    entries(PCI).into_iter().find(|d| {
        opt_str(d.join("vendor")).as_deref() == Some(NVIDIA_VENDOR)
            && opt_str(d.join("class")).is_some_and(|c| c.starts_with(DISPLAY_CLASS_PREFIX))
    })
}

/// `active`, `suspended`, ... — read without touching the GPU.
pub fn runtime_status() -> Option<String> {
    nvidia_device().and_then(|d| opt_str(d.join("power/runtime_status")))
}

pub fn is_awake() -> bool {
    runtime_status().as_deref() == Some("active")
}

#[derive(Debug, Clone, Default)]
pub struct GpuStatus {
    pub name: Option<String>,
    pub pstate: Option<String>,
    pub power_w: Option<f64>,
    pub limit_w: Option<f64>,
    pub max_limit_w: Option<f64>,
    pub temp_c: Option<f64>,
    pub clock_mhz: Option<f64>,
    pub util_pct: Option<f64>,
    /// Active clock-limiting reasons, in plain words.
    pub reasons: Vec<&'static str>,
}

impl GpuStatus {
    /// The known Gen 10 fault where the driver pins the GPU far below its
    /// rating: worth flagging when it happens under load.
    pub fn looks_stuck_low(&self) -> bool {
        match (self.limit_w, self.max_limit_w) {
            (Some(l), Some(m)) if m > 0.0 => l < m * 0.5,
            _ => false,
        }
    }
}

fn num(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok()
}

fn active(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("active")
}

/// Queries the GPU only if it is already awake. Returns `None` when asleep,
/// absent, or when `nvidia-smi` is unavailable.
pub fn status() -> Option<GpuStatus> {
    if !is_awake() {
        return None;
    }
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,pstate,power.draw,enforced.power.limit,power.max_limit,\
             temperature.gpu,clocks.gr,utilization.gpu,\
             clocks_event_reasons.sw_power_cap,clocks_event_reasons.hw_slowdown,\
             clocks_event_reasons.sw_thermal_slowdown,clocks_event_reasons.hw_thermal_slowdown,\
             clocks_event_reasons.hw_power_brake_slowdown",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let f: Vec<&str> = line.lines().next()?.split(',').collect();
    if f.len() < 13 {
        return None;
    }
    let mut reasons = Vec::new();
    for (i, text) in [
        (8, "software power cap"),
        (9, "hardware slowdown"),
        (10, "software thermal slowdown"),
        (11, "hardware thermal slowdown"),
        (12, "power brake"),
    ] {
        if active(f[i]) {
            reasons.push(text);
        }
    }
    Some(GpuStatus {
        name: Some(f[0].trim().to_string()),
        pstate: Some(f[1].trim().to_string()),
        power_w: num(f[2]),
        limit_w: num(f[3]),
        max_limit_w: num(f[4]),
        temp_c: num(f[5]),
        clock_mhz: num(f[6]),
        util_pct: num(f[7]),
        reasons,
    })
}
