//! CPU topology and the frequency scaling knobs that belong to the OS rather
//! than to firmware.

use crate::sysfs::{entries, opt_str, opt_u64};

const CPU_DIR: &str = "/sys/devices/system/cpu";

/// CPUs that have a cpufreq directory, in numeric order.
pub fn online_cpus() -> Vec<u32> {
    let mut v: Vec<u32> = entries(CPU_DIR)
        .into_iter()
        .filter(|p| p.join("cpufreq").is_dir())
        .filter_map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("cpu"))
                .and_then(|n| n.parse::<u32>().ok())
        })
        .collect();
    v.sort_unstable();
    v
}

#[derive(Debug, Clone)]
pub struct CpuFreq {
    pub cpu: u32,
    pub cur_khz: Option<u64>,
    pub min_khz: Option<u64>,
    pub max_khz: Option<u64>,
}

pub fn frequencies(cpus: &[u32]) -> Vec<CpuFreq> {
    cpus.iter()
        .map(|&cpu| {
            let d = format!("{CPU_DIR}/cpu{cpu}/cpufreq");
            CpuFreq {
                cpu,
                cur_khz: opt_u64(format!("{d}/scaling_cur_freq")),
                min_khz: opt_u64(format!("{d}/cpuinfo_min_freq")),
                max_khz: opt_u64(format!("{d}/cpuinfo_max_freq")),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct ScalingPolicy {
    pub driver: Option<String>,
    pub governor: Option<String>,
    /// Energy/performance preference. `performance` here rules out the OS as
    /// the cause of low clocks.
    pub epp: Option<String>,
    pub no_turbo: Option<bool>,
    pub max_perf_pct: Option<u64>,
}

impl ScalingPolicy {
    pub fn read() -> Self {
        let d = format!("{CPU_DIR}/cpu0/cpufreq");
        Self {
            driver: opt_str(format!("{d}/scaling_driver")),
            governor: opt_str(format!("{d}/scaling_governor")),
            epp: opt_str(format!("{d}/energy_performance_preference")),
            no_turbo: opt_u64(format!("{CPU_DIR}/intel_pstate/no_turbo")).map(|v| v != 0),
            max_perf_pct: opt_u64(format!("{CPU_DIR}/intel_pstate/max_perf_pct")),
        }
    }
}

/// Model name from /proc/cpuinfo.
pub fn model_name() -> Option<String> {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()?
        .lines()
        .find(|l| l.starts_with("model name"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_string())
}
