//! Battery state and charging policy.
//!
//! Charging policy goes through the standard `charge_types` power-supply
//! attribute, which on Legions maps the vendor's two switches onto one choice:
//! `Fast` (rapid charge), `Standard`, and `Long_Life` (the conservation mode
//! that stops charging well short of full to slow wear). The exact cap in
//! `Long_Life` is decided by firmware and not exposed, so it is not claimed.
//!
//! The battery serial number is readable here too; it is deliberately not
//! collected.

use crate::sysfs::{entries, opt_str, opt_u64};
use std::path::PathBuf;

const PS: &str = "/sys/class/power_supply";
const IDEAPAD: &str = "/sys/bus/platform/devices/VPC2004:00";

#[derive(Debug, Clone, Default)]
pub struct Battery {
    pub path: PathBuf,
    pub percent: Option<u64>,
    pub status: Option<String>,
    pub energy_now_wh: Option<f64>,
    pub energy_full_wh: Option<f64>,
    pub energy_design_wh: Option<f64>,
    pub cycles: Option<u64>,
    /// Watts flowing in or out right now.
    pub power_w: Option<f64>,
    /// Current charging policy, e.g. "Fast".
    pub charge_type: Option<String>,
    /// All policies the firmware offers.
    pub charge_types: Vec<String>,
    /// USB ports keep powering devices while the laptop sleeps or is off.
    pub usb_charging: Option<bool>,
}

impl Battery {
    /// Capacity left relative to the design capacity, in percent.
    pub fn health_percent(&self) -> Option<f64> {
        match (self.energy_full_wh, self.energy_design_wh) {
            (Some(f), Some(d)) if d > 0.0 => Some(100.0 * f / d),
            _ => None,
        }
    }

    pub fn charge_types_path(&self) -> PathBuf {
        self.path.join("charge_types")
    }
}

fn wh(v: Option<u64>) -> Option<f64> {
    v.map(|x| x as f64 / 1e6)
}

/// Parses `"[Fast] Standard Long_Life"` into (current, all).
pub fn parse_charge_types(s: &str) -> (Option<String>, Vec<String>) {
    let mut current = None;
    let mut all = Vec::new();
    for tok in s.split_whitespace() {
        let name = tok.trim_matches(|c| c == '[' || c == ']').to_string();
        if tok.starts_with('[') {
            current = Some(name.clone());
        }
        all.push(name);
    }
    (current, all)
}

pub fn battery() -> Option<Battery> {
    let path = entries(PS)
        .into_iter()
        .find(|p| opt_str(p.join("type")).as_deref() == Some("Battery"))?;
    let (charge_type, charge_types) = opt_str(path.join("charge_types"))
        .map(|s| parse_charge_types(&s))
        .unwrap_or_default();
    Some(Battery {
        percent: opt_u64(path.join("capacity")),
        status: opt_str(path.join("status")),
        energy_now_wh: wh(opt_u64(path.join("energy_now"))),
        energy_full_wh: wh(opt_u64(path.join("energy_full"))),
        energy_design_wh: wh(opt_u64(path.join("energy_full_design"))),
        cycles: opt_u64(path.join("cycle_count")),
        power_w: wh(opt_u64(path.join("power_now"))),
        charge_type,
        charge_types,
        usb_charging: opt_u64(format!("{IDEAPAD}/usb_charging")).map(|v| v != 0),
        path,
    })
}

pub fn usb_charging_path() -> PathBuf {
    PathBuf::from(format!("{IDEAPAD}/usb_charging"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_current_and_choices() {
        let (cur, all) = parse_charge_types("[Fast] Standard Long_Life");
        assert_eq!(cur.as_deref(), Some("Fast"));
        assert_eq!(all, vec!["Fast", "Standard", "Long_Life"]);
        let (cur, _) = parse_charge_types("Fast Standard [Long_Life]");
        assert_eq!(cur.as_deref(), Some("Long_Life"));
    }
}
