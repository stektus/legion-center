//! RAPL power limits and the package energy counter.
//!
//! Two independent zone families exist and confusing them costs hours:
//!
//! * `intel-rapl:N` is the MSR interface. On Legion Gen 10 firmware locks it
//!   (see [`crate::msr::PkgPowerLimit::locked`]) and leaves it *disabled*, so
//!   its generous numbers never take effect.
//! * `intel-rapl-mmio:N` is the MMIO interface. This is the one the firmware
//!   actually programs at boot and the one that binds.
//!
//! Always believe the zone whose `enabled` is true, not the larger number.

use crate::sysfs::{entries, opt_str, opt_u64};
use std::path::{Path, PathBuf};
use std::time::Instant;

const POWERCAP: &str = "/sys/class/powercap";

#[derive(Debug, Clone)]
pub struct Constraint {
    pub index: usize,
    /// "long_term" (PL1), "short_term" (PL2), "peak_power" (PL4).
    pub name: Option<String>,
    pub power_limit_uw: Option<u64>,
    pub time_window_us: Option<u64>,
    pub max_power_uw: Option<u64>,
}

impl Constraint {
    pub fn watts(&self) -> Option<f64> {
        self.power_limit_uw.map(|v| v as f64 / 1e6)
    }
}

#[derive(Debug, Clone)]
pub struct Zone {
    pub path: PathBuf,
    /// Directory name, e.g. "intel-rapl-mmio:0".
    pub id: String,
    /// Contents of `name`, e.g. "package-0".
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub constraints: Vec<Constraint>,
    pub max_energy_range_uj: Option<u64>,
    pub has_energy: bool,
}

impl Zone {
    /// True for the MMIO family, which is the enforced one on this hardware.
    pub fn is_mmio(&self) -> bool {
        self.id.contains("-mmio")
    }

    pub fn is_package(&self) -> bool {
        self.name
            .as_deref()
            .is_some_and(|n| n.starts_with("package"))
    }

    pub fn constraint(&self, name: &str) -> Option<&Constraint> {
        self.constraints
            .iter()
            .find(|c| c.name.as_deref() == Some(name))
    }

    fn read(path: &Path) -> Option<Zone> {
        let id = path.file_name()?.to_str()?.to_string();
        if !id.starts_with("intel-rapl") {
            return None;
        }
        let mut constraints = Vec::new();
        for index in 0..8 {
            let limit = path.join(format!("constraint_{index}_power_limit_uw"));
            let name = path.join(format!("constraint_{index}_name"));
            if !limit.exists() && !name.exists() {
                continue;
            }
            constraints.push(Constraint {
                index,
                name: opt_str(&name),
                power_limit_uw: opt_u64(&limit),
                time_window_us: opt_u64(path.join(format!("constraint_{index}_time_window_us"))),
                max_power_uw: opt_u64(path.join(format!("constraint_{index}_max_power_uw"))),
            });
        }
        Some(Zone {
            id,
            name: opt_str(path.join("name")),
            enabled: opt_u64(path.join("enabled")).map(|v| v != 0),
            constraints,
            max_energy_range_uj: opt_u64(path.join("max_energy_range_uj")),
            has_energy: path.join("energy_uj").exists(),
            path: path.to_path_buf(),
        })
    }
}

/// All RAPL zones, both families, outermost first.
pub fn zones() -> Vec<Zone> {
    entries(POWERCAP)
        .iter()
        .filter_map(|p| Zone::read(p))
        .collect()
}

/// The zone that actually constrains the package: a package zone that is
/// enabled. When several qualify, the MMIO one wins, because that is the
/// interface firmware programs.
pub fn binding_package_zone(zones: &[Zone]) -> Option<&Zone> {
    let enabled: Vec<&Zone> = zones
        .iter()
        .filter(|z| z.is_package() && z.enabled == Some(true))
        .collect();
    enabled
        .iter()
        .find(|z| z.is_mmio())
        .or_else(|| enabled.first())
        .copied()
}

/// Reads the package energy counter and turns successive readings into watts.
/// The counter is root-only and wraps, which is handled here.
pub struct EnergyProbe {
    path: PathBuf,
    wrap_at: u64,
    last: u64,
    at: Instant,
}

impl EnergyProbe {
    /// Picks the first package zone that exposes an energy counter. The MMIO
    /// zones do not have one, so this is always an MSR zone.
    pub fn new() -> std::io::Result<Self> {
        let zone = zones()
            .into_iter()
            .find(|z| z.is_package() && z.has_energy && !z.is_mmio())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no package RAPL zone with an energy counter",
                )
            })?;
        let path = zone.path.join("energy_uj");
        let last = crate::sysfs::read_u64(&path)?;
        Ok(EnergyProbe {
            wrap_at: zone.max_energy_range_uj.unwrap_or(u64::MAX),
            path,
            last,
            at: Instant::now(),
        })
    }

    /// Average package power since the previous call, in watts.
    pub fn sample(&mut self) -> std::io::Result<f64> {
        let now = crate::sysfs::read_u64(&self.path)?;
        let at = Instant::now();
        let delta = if now >= self.last {
            now - self.last
        } else {
            now + self.wrap_at.saturating_sub(self.last)
        };
        let secs = at.duration_since(self.at).as_secs_f64();
        self.last = now;
        self.at = at;
        Ok(if secs > 0.0 {
            delta as f64 / 1e6 / secs
        } else {
            0.0
        })
    }
}
