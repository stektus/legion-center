//! Fan control as exposed by `lenovo-wmi-other` through hwmon.
//!
//! `fanN_target` is a **fixed speed**, not a floor. Measured on the reference
//! machine: with the target at 2500 rpm and the CPU at 120 W, the fans stayed
//! at exactly 2500 for 40 seconds while the package climbed from 78 to 93 C —
//! the firmware does not raise it. In auto mode the same load spins them past
//! 3400 rpm and holds 82-89 C. So any non-zero target hands cooling over to
//! whoever wrote it; that is why only the daemon, which watches temperature
//! and falls back to auto on exit, is allowed to keep one.
//!
//! `0` means auto. Non-zero values must be multiples of `fanN_div` inside
//! `fanN_min..=fanN_max`, or the driver rejects them.

use crate::sysfs::{entries, opt_str, opt_u64};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Fan {
    pub index: u32,
    pub rpm: Option<u64>,
    /// 0 = firmware auto.
    pub target: Option<u64>,
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub div: Option<u64>,
    pub target_path: PathBuf,
}

impl Fan {
    pub fn is_auto(&self) -> bool {
        self.target == Some(0)
    }

    /// Whether `rpm` is a value the driver will accept.
    pub fn accepts(&self, rpm: u64) -> bool {
        if rpm == 0 {
            return true;
        }
        let (Some(lo), Some(hi)) = (self.min, self.max) else {
            return false;
        };
        let div = self.div.unwrap_or(1).max(1);
        rpm >= lo && rpm <= hi && rpm % div == 0
    }

    /// Nearest accepted value at or below `rpm`, clamped into range.
    pub fn snap(&self, rpm: u64) -> u64 {
        if rpm == 0 {
            return 0;
        }
        let lo = self.min.unwrap_or(rpm);
        let hi = self.max.unwrap_or(rpm);
        let div = self.div.unwrap_or(1).max(1);
        let v = rpm.clamp(lo, hi);
        (v / div * div).max(lo)
    }
}

/// The hwmon directory of the Lenovo WMI driver, if bound.
pub fn hwmon_dir() -> Option<PathBuf> {
    entries("/sys/class/hwmon")
        .into_iter()
        .find(|p| opt_str(p.join("name")).as_deref() == Some("lenovo_wmi_other"))
}

pub fn fans() -> Vec<Fan> {
    let Some(dir) = hwmon_dir() else {
        return Vec::new();
    };
    let mut v = Vec::new();
    for index in 1..=8u32 {
        let target_path = dir.join(format!("fan{index}_target"));
        let input = dir.join(format!("fan{index}_input"));
        if !input.exists() && !target_path.exists() {
            continue;
        }
        v.push(Fan {
            index,
            rpm: opt_u64(&input),
            target: opt_u64(&target_path),
            min: opt_u64(dir.join(format!("fan{index}_min"))),
            max: opt_u64(dir.join(format!("fan{index}_max"))),
            div: opt_u64(dir.join(format!("fan{index}_div"))),
            target_path,
        });
    }
    v
}
