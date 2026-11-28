//! Whether the machine is on mains. Raising a power limit on battery drains it
//! fast and can exceed what the pack delivers, so writes check this first.

use crate::sysfs::{entries, opt_str, opt_u64};

const PS: &str = "/sys/class/power_supply";

#[derive(Debug, Clone, Default)]
pub struct PowerSupply {
    pub on_mains: bool,
    pub battery_percent: Option<u64>,
    pub battery_status: Option<String>,
}

impl PowerSupply {
    pub fn read() -> Self {
        let mut s = Self::default();
        for dev in entries(PS) {
            match opt_str(dev.join("type")).as_deref() {
                Some("Mains") => {
                    if opt_u64(dev.join("online")) == Some(1) {
                        s.on_mains = true;
                    }
                }
                Some("USB") => {
                    // A USB-C charger counts as mains only while it is online.
                    if opt_u64(dev.join("online")) == Some(1) {
                        s.on_mains = true;
                    }
                }
                Some("Battery") => {
                    s.battery_percent = opt_u64(dev.join("capacity"));
                    s.battery_status = opt_str(dev.join("status"));
                }
                _ => {}
            }
        }
        s
    }
}
