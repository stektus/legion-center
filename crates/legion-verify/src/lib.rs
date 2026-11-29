//! Measuring what the machine actually does under load.
//!
//! A configured limit and an enforced limit are different things, and on this
//! hardware they routinely disagree. The only way to tell them apart is to
//! load the CPU, read the package energy counter, and ask the silicon itself
//! why it is holding back.

pub mod load;

use legion_hal::msr::{self, Msr};
use legion_hal::{cpu, rapl, thermal};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Config {
    pub seconds: u64,
    pub threads: usize,
    pub sample_every: Duration,
    /// Abort early above this package temperature. The firmware trips long
    /// before this; the check exists so a test never sits at the edge.
    pub abort_above_c: f64,
    /// When set, the run ends at the next sample, so a caller's Ctrl+C
    /// handler can stop the load and let the caller restore what it changed.
    pub cancel: Option<&'static AtomicBool>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            seconds: 30,
            threads: cpu::online_cpus().len().max(1),
            sample_every: Duration::from_secs(2),
            abort_above_c: 95.0,
            cancel: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub at_s: f64,
    pub watts: f64,
    pub mhz: Option<f64>,
    pub temp_c: Option<f64>,
    pub fans: Vec<u64>,
    pub causes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub load_kind: &'static str,
    pub threads: usize,
    pub samples: Vec<Sample>,
    /// Average over the second half, once the machine has settled.
    pub steady_watts: f64,
    pub steady_mhz: Option<f64>,
    pub peak_watts: f64,
    pub max_temp_c: Option<f64>,
    pub thermal_trip_c: Option<u32>,
    pub power_limited: bool,
    pub thermally_limited: bool,
    pub aborted_hot: bool,
    pub interrupted: bool,
}

impl Report {
    /// Plain-language verdict, which is what a user actually needs.
    pub fn verdict(&self) -> String {
        if self.aborted_hot {
            return "stopped early on temperature".into();
        }
        if self.interrupted {
            return "interrupted".into();
        }
        match (self.power_limited, self.thermally_limited) {
            (true, false) => {
                let headroom = self
                    .thermal_trip_c
                    .zip(self.max_temp_c)
                    .map(|(trip, max)| {
                        format!(", {:.0} degrees below the thermal trip", trip as f64 - max)
                    })
                    .unwrap_or_default();
                format!(
                    "held by the power limit at {:.1} W{headroom} — cooling is not the constraint",
                    self.steady_watts
                )
            }
            (false, true) => "held by temperature; cooling is the constraint".into(),
            (true, true) => "held by both power and temperature".into(),
            (false, false) => format!(
                "not limited at {:.1} W; the load may be too light to reach the ceiling",
                self.steady_watts
            ),
        }
    }
}

/// Runs the load and samples the machine. Needs root for the energy counter.
pub fn run(cfg: &Config) -> io::Result<Report> {
    let cpus = cpu::online_cpus();
    let msr = Msr::open(&cpus).ok();
    let mut energy = rapl::EnergyProbe::new()?;
    let mut freq = msr.as_ref().and_then(|m| msr::FrequencyProbe::new(m).ok());
    let trip = msr
        .as_ref()
        .and_then(|m| msr::ThermalTarget::read(m).ok())
        .map(|t| t.trip_c());

    let load = load::Load::start(cfg.threads);
    let start = Instant::now();
    let mut samples = Vec::new();
    let mut aborted_hot = false;
    let mut interrupted = false;
    let cancelled = || cfg.cancel.is_some_and(|c| c.load(Ordering::SeqCst));

    // Let the counters advance before the first reading.
    std::thread::sleep(cfg.sample_every);
    let _ = energy.sample();
    if let (Some(f), Some(m)) = (freq.as_mut(), msr.as_ref()) {
        let _ = f.sample(m);
    }

    while start.elapsed().as_secs() < cfg.seconds {
        std::thread::sleep(cfg.sample_every);
        if cancelled() {
            interrupted = true;
            break;
        }
        let watts = energy.sample()?;
        let mhz = match (freq.as_mut(), msr.as_ref()) {
            (Some(f), Some(m)) => f.sample(m).ok(),
            _ => None,
        };
        let temp_c = thermal::package_temp_c();
        let causes = msr
            .as_ref()
            .and_then(|m| m.read_any(msr::reg::CORE_PERF_LIMIT_REASONS).ok())
            .map(|v| {
                msr::limit_reasons(v)
                    .now
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        samples.push(Sample {
            at_s: start.elapsed().as_secs_f64(),
            watts,
            mhz,
            temp_c,
            fans: thermal::fans().iter().map(|f| f.rpm).collect(),
            causes,
        });

        if temp_c.is_some_and(|t| t >= cfg.abort_above_c) {
            aborted_hot = true;
            break;
        }
    }
    drop(load);

    let tail = &samples[samples.len().saturating_sub(samples.len().max(2) / 2)..];
    let steady_watts = avg(tail.iter().map(|s| s.watts));
    let steady_mhz = {
        let v: Vec<f64> = tail.iter().filter_map(|s| s.mhz).collect();
        (!v.is_empty()).then(|| avg(v.into_iter()))
    };

    let power_limited = samples.iter().any(|s| {
        s.causes
            .iter()
            .any(|c| c.starts_with("PL1") || c.starts_with("PL2"))
    });
    let thermally_limited = samples
        .iter()
        .any(|s| s.causes.iter().any(|c| c == "thermal" || c == "PROCHOT"));

    Ok(Report {
        load_kind: load::kind(),
        threads: cfg.threads,
        peak_watts: samples.iter().map(|s| s.watts).fold(0.0, f64::max),
        max_temp_c: samples
            .iter()
            .filter_map(|s| s.temp_c)
            .fold(None, |acc, t| Some(acc.map_or(t, |a: f64| a.max(t)))),
        thermal_trip_c: trip,
        steady_watts,
        steady_mhz,
        power_limited,
        thermally_limited,
        aborted_hot,
        interrupted,
        samples,
    })
}

fn avg(it: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = it.fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n == 0 {
        0.0
    } else {
        sum / n as f64
    }
}
