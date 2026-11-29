//! Publishes what only root can measure, for the desktop window to show.
//!
//! The package energy counter and the MSRs are root-only, so an unprivileged
//! window cannot read watts, clocks or the reason the CPU is held back. The
//! daemon can, and writes them to a world-readable file.
//!
//! It does so only while the window is open: measuring costs little, but
//! nothing is better than little when nobody is looking. The window is
//! recognised by its process name.

use legion_hal::msr::{self, Msr};
use legion_hal::{cpu, rapl};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATE_DIR: &str = "/run/legion-center";
pub const STATE_FILE: &str = "/run/legion-center/state";
/// Process name of the desktop window.
const VIEWER_COMM: &str = "legion-center";

/// What the main loop knows and wants shown alongside the measurements.
pub struct Info<'a> {
    pub mode: &'a str,
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub fan: &'a str,
}

pub struct Publisher {
    energy: Option<rapl::EnergyProbe>,
    msr: Option<Msr>,
    freq: Option<msr::FrequencyProbe>,
    /// The counters were read on the previous tick, so a delta is meaningful.
    primed: bool,
    viewer_pid: Option<u32>,
}

impl Publisher {
    pub fn new() -> Self {
        let msr = Msr::open(&cpu::online_cpus()).ok();
        let freq = msr.as_ref().and_then(|m| msr::FrequencyProbe::new(m).ok());
        Self {
            energy: rapl::EnergyProbe::new().ok(),
            msr,
            freq,
            primed: false,
            viewer_pid: None,
        }
    }

    /// Whether the window is open. Remembers its pid so the full /proc scan
    /// happens only when it is not already known.
    fn viewer_present(&mut self) -> bool {
        if let Some(pid) = self.viewer_pid {
            if comm_of(pid).as_deref() == Some(VIEWER_COMM) {
                return true;
            }
            self.viewer_pid = None;
        }
        let Ok(dir) = fs::read_dir("/proc") else {
            return false;
        };
        for entry in dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            if comm_of(pid).as_deref() == Some(VIEWER_COMM) {
                self.viewer_pid = Some(pid);
                return true;
            }
        }
        false
    }

    pub fn tick(&mut self, info: &Info) {
        if !self.viewer_present() {
            self.primed = false;
            return;
        }
        let watts = self.energy.as_mut().and_then(|p| p.sample().ok());
        let mhz = match (self.freq.as_mut(), self.msr.as_ref()) {
            (Some(f), Some(m)) => f.sample(m).ok(),
            _ => None,
        };
        // The first reading after a gap averages over the whole gap, which
        // would show idle numbers for a busy machine; skip it.
        if !self.primed {
            self.primed = true;
            return;
        }
        let reasons = self
            .msr
            .as_ref()
            .and_then(|m| m.read_any(msr::reg::CORE_PERF_LIMIT_REASONS).ok())
            .map(|v| msr::limit_reasons(v).now.join(", "));
        let trip = self
            .msr
            .as_ref()
            .and_then(|m| msr::ThermalTarget::read(m).ok())
            .map(|t| t.trip_c());

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut out = String::new();
        let mut put = |k: &str, v: String| {
            out.push_str(k);
            out.push('=');
            out.push_str(&v);
            out.push('\n');
        };
        put("updated", now.to_string());
        put("mode", info.mode.to_string());
        put("pl1_w", fmt(info.pl1_w));
        put("pl2_w", fmt(info.pl2_w));
        put("package_w", fmt(watts));
        put("avg_mhz", fmt(mhz));
        // Left out when the MSR could not be read, so the window can tell
        // "nothing holds it back" from "nothing says".
        if let Some(r) = reasons {
            put("limited_by", r);
        }
        put(
            "thermal_trip_c",
            trip.map(|t| t.to_string()).unwrap_or_default(),
        );
        put("fan", info.fan.to_string());
        if let Err(e) = write_atomic(Path::new(STATE_FILE), &out) {
            eprintln!("state: {e}");
        }
    }
}

fn fmt(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.1}")).unwrap_or_default()
}

fn comm_of(pid: u32) -> Option<String> {
    fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|s| s.trim().to_string())
}

/// Write to a temporary file and rename, so a reader never sees half a file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
    }
    fs::rename(tmp, path)
}
