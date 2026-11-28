//! Where a safe upper bound for a power limit comes from.
//!
//! Never from a constant in this source tree. Numbers that are right for one
//! Legion are wrong for another: a Pro 7 with a bigger cooler tolerates limits
//! that would cook a Pro 5. Every bound here is read from the machine.
//!
//! Two independent sources are consulted and the lower one wins:
//!
//! * Intel DTT (`proc_thermal_pci/.../power_limits`) states what the silicon
//!   and platform accept.
//! * The Lenovo WMI attributes state what the vendor allows in custom mode.

use crate::firmware::FirmwareAttributes;
use crate::sysfs::{entries, opt_u64};
use std::path::PathBuf;

const DTT_DRIVER: &str = "/sys/bus/pci/drivers/proc_thermal_pci";

/// Bounds reported by the Intel Dynamic Tuning device.
#[derive(Debug, Clone, Default)]
pub struct DttBounds {
    pub device: Option<PathBuf>,
    pub pl1_min_uw: Option<u64>,
    pub pl1_max_uw: Option<u64>,
    pub pl1_step_uw: Option<u64>,
    pub pl2_min_uw: Option<u64>,
    pub pl2_max_uw: Option<u64>,
}

impl DttBounds {
    pub fn read() -> Self {
        let Some(dev) = entries(DTT_DRIVER)
            .into_iter()
            .find(|p| p.join("power_limits").is_dir())
        else {
            return Self::default();
        };
        let d = dev.join("power_limits");
        Self {
            pl1_min_uw: opt_u64(d.join("power_limit_0_min_uw")),
            pl1_max_uw: opt_u64(d.join("power_limit_0_max_uw")),
            pl1_step_uw: opt_u64(d.join("power_limit_0_step_uw")),
            pl2_min_uw: opt_u64(d.join("power_limit_1_min_uw")),
            pl2_max_uw: opt_u64(d.join("power_limit_1_max_uw")),
            device: Some(dev),
        }
    }
}

/// The bound actually used when clamping, plus where it came from, so the
/// reason can be shown to the user instead of a bare number.
#[derive(Debug, Clone)]
pub struct Bound {
    pub watts: f64,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct PowerBounds {
    pub pl1_max: Option<Bound>,
    pub pl2_max: Option<Bound>,
    pub pl1_min: Option<Bound>,
    pub pl2_min: Option<Bound>,
}

impl PowerBounds {
    /// Combines both sources, keeping the stricter bound of the two.
    pub fn read(fw: &FirmwareAttributes) -> Self {
        let dtt = DttBounds::read();

        let vendor_max = |name: &str| -> Option<Bound> {
            fw.get(name)
                .and_then(|a| a.max)
                .filter(|&v| v > 0)
                .map(|v| Bound {
                    watts: v as f64,
                    source: format!("Lenovo {name}"),
                })
        };
        let vendor_min = |name: &str| -> Option<Bound> {
            fw.get(name)
                .and_then(|a| a.min)
                .filter(|&v| v > 0)
                .map(|v| Bound {
                    watts: v as f64,
                    source: format!("Lenovo {name}"),
                })
        };
        // A source that reports min == max is telling us the value is fixed,
        // not that it is a floor. Taken literally it would clamp every request
        // up to that number, which is how a safety check becomes a hazard.
        let pl1_adjustable = matches!(
            (dtt.pl1_min_uw, dtt.pl1_max_uw),
            (Some(lo), Some(hi)) if lo < hi
        );
        let pl2_adjustable = matches!(
            (dtt.pl2_min_uw, dtt.pl2_max_uw),
            (Some(lo), Some(hi)) if lo < hi
        );
        let dtt_bound = |uw: Option<u64>, what: &str, adjustable: bool| -> Option<Bound> {
            if !adjustable {
                return None;
            }
            uw.filter(|&v| v > 0).map(|v| Bound {
                watts: v as f64 / 1e6,
                source: format!("Intel DTT {what}"),
            })
        };

        Self {
            pl1_max: stricter_max(
                vendor_max("ppt_pl1_spl"),
                dtt_bound(dtt.pl1_max_uw, "PL1 max", pl1_adjustable),
            ),
            pl2_max: stricter_max(
                vendor_max("ppt_pl2_sppt"),
                dtt_bound(dtt.pl2_max_uw, "PL2 max", pl2_adjustable),
            ),
            pl1_min: looser_min(
                vendor_min("ppt_pl1_spl"),
                dtt_bound(dtt.pl1_min_uw, "PL1 min", pl1_adjustable),
            ),
            pl2_min: looser_min(
                vendor_min("ppt_pl2_sppt"),
                dtt_bound(dtt.pl2_min_uw, "PL2 min", pl2_adjustable),
            ),
        }
    }
}

/// Of two upper bounds keep the smaller: the stricter one is always safe.
fn stricter_max(a: Option<Bound>, b: Option<Bound>) -> Option<Bound> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if x.watts <= y.watts { x } else { y }),
        (x, y) => x.or(y),
    }
}

/// Of two lower bounds keep the larger, for the same reason.
fn looser_min(a: Option<Bound>, b: Option<Bound>) -> Option<Bound> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if x.watts >= y.watts { x } else { y }),
        (x, y) => x.or(y),
    }
}
