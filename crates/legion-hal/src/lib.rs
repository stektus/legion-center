//! Read-only hardware access for Lenovo Legion laptops on Linux.
//!
//! This crate deliberately uses only in-tree kernel interfaces — sysfs,
//! hwmon, the `firmware-attributes` class exposed by `lenovo-wmi-other`, and
//! `/dev/cpu/*/msr`. There is no out-of-tree kernel module to break on a
//! kernel update.
//!
//! Nothing in this crate writes. Applying settings belongs to the daemon, so
//! that reading hardware stays safe to do from anywhere.

pub mod battery;
pub mod bounds;
pub mod cpu;
pub mod dmi;
pub mod fans;
pub mod firmware;
pub mod gpu;
pub mod msr;
pub mod power_supply;
pub mod profile;
pub mod rapl;
pub mod sysfs;
pub mod thermal;

/// One snapshot of everything worth knowing about the machine.
pub struct Machine {
    pub dmi: dmi::Dmi,
    pub cpu_model: Option<String>,
    pub cpus: Vec<u32>,
    pub scaling: cpu::ScalingPolicy,
    pub profiles: profile::Profiles,
    pub firmware: firmware::FirmwareAttributes,
    pub rapl_zones: Vec<rapl::Zone>,
    pub package_temp_c: Option<f64>,
    pub fans: Vec<thermal::Fan>,
}

impl Machine {
    pub fn probe() -> Self {
        Self {
            dmi: dmi::Dmi::read(),
            cpu_model: cpu::model_name(),
            cpus: cpu::online_cpus(),
            scaling: cpu::ScalingPolicy::read(),
            profiles: profile::Profiles::read(),
            firmware: firmware::FirmwareAttributes::read(),
            rapl_zones: rapl::zones(),
            package_temp_c: thermal::package_temp_c(),
            fans: thermal::fans(),
        }
    }

    /// The RAPL zone that actually constrains the package right now.
    pub fn binding_zone(&self) -> Option<&rapl::Zone> {
        rapl::binding_package_zone(&self.rapl_zones)
    }

    /// True when the machine looks like something this tool understands.
    pub fn is_supported_vendor(&self) -> bool {
        self.dmi.is_lenovo() && !self.firmware.attributes.is_empty()
    }
}
