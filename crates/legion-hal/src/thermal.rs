//! Temperatures and fans, read through hwmon.

use crate::sysfs::{entries, opt_str, opt_u64};
use std::path::PathBuf;

const HWMON: &str = "/sys/class/hwmon";

fn hwmon_named(name: &str) -> Option<PathBuf> {
    entries(HWMON)
        .into_iter()
        .find(|p| opt_str(p.join("name")).as_deref() == Some(name))
}

/// CPU package temperature in degrees Celsius.
pub fn package_temp_c() -> Option<f64> {
    let dir = hwmon_named("coretemp")?;
    for entry in entries(&dir) {
        let name = entry.file_name()?.to_str()?.to_string();
        if !name.ends_with("_label") {
            continue;
        }
        if opt_str(&entry)?.contains("Package") {
            let input = dir.join(name.replace("_label", "_input"));
            return opt_u64(input).map(|v| v as f64 / 1000.0);
        }
    }
    None
}

/// Highest per-core temperature, which can lead the package reading.
pub fn hottest_core_c() -> Option<f64> {
    let dir = hwmon_named("coretemp")?;
    entries(&dir)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("temp") && n.ends_with("_input"))
        })
        .filter_map(opt_u64)
        .max()
        .map(|v| v as f64 / 1000.0)
}

#[derive(Debug, Clone)]
pub struct Fan {
    pub index: usize,
    pub rpm: u64,
}

/// Fan speeds exposed by the Lenovo WMI driver.
pub fn fans() -> Vec<Fan> {
    let Some(dir) = hwmon_named("lenovo_wmi_other") else {
        return Vec::new();
    };
    entries(&dir)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("fan") && n.ends_with("_input"))
        })
        .enumerate()
        .filter_map(|(index, p)| opt_u64(p).map(|rpm| Fan { index, rpm }))
        .collect()
}
