//! Lenovo WMI firmware attributes: the vendor's own power and thermal knobs.
//!
//! Two things make these easy to misread. They are only writable while the
//! platform profile is `custom` (otherwise the write returns EBUSY), and the
//! values they report are the *custom mode table*, not what is currently
//! enforced — which is why they can read 70 W while the machine runs at 30 W.
//!
//! `min_value`/`max_value` are the firmware's own declared bounds. A safe tool
//! clamps to them instead of carrying numbers copied from another model.

use crate::sysfs::{entries, opt_str};
use std::path::PathBuf;

const CLASS: &str = "/sys/class/firmware-attributes";

#[derive(Debug, Clone)]
pub struct Attribute {
    pub name: String,
    pub path: PathBuf,
    pub display_name: Option<String>,
    pub kind: Option<String>,
    pub current: Option<i64>,
    pub default: Option<i64>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub step: Option<i64>,
}

impl Attribute {
    /// Whether the firmware declares a usable range. Some attributes report
    /// min = max = 0, meaning "read-only on this machine".
    pub fn is_tunable(&self) -> bool {
        matches!((self.min, self.max), (Some(lo), Some(hi)) if hi > lo)
    }

    /// Clamp a requested value into what the firmware itself allows.
    pub fn clamp(&self, value: i64) -> i64 {
        let lo = self.min.unwrap_or(value);
        let hi = self.max.unwrap_or(value);
        value.clamp(lo.min(hi), hi.max(lo))
    }
}

#[derive(Debug, Clone, Default)]
pub struct FirmwareAttributes {
    pub device: Option<String>,
    pub attributes: Vec<Attribute>,
}

impl FirmwareAttributes {
    pub fn read() -> Self {
        let Some(dev) = entries(CLASS).into_iter().find(|p| p.is_dir()) else {
            return Self::default();
        };
        let device = dev.file_name().and_then(|n| n.to_str()).map(String::from);
        let mut attributes = Vec::new();
        for entry in entries(dev.join("attributes")) {
            let Some(name) = entry.file_name().and_then(|n| n.to_str()).map(String::from) else {
                continue;
            };
            let num = |f: &str| opt_str(entry.join(f)).and_then(|s| s.parse::<i64>().ok());
            attributes.push(Attribute {
                display_name: opt_str(entry.join("display_name")),
                kind: opt_str(entry.join("type")),
                current: num("current_value"),
                default: num("default_value"),
                min: num("min_value"),
                max: num("max_value"),
                step: num("scalar_increment"),
                path: entry,
                name,
            });
        }
        Self { device, attributes }
    }

    pub fn get(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.name == name)
    }
}
