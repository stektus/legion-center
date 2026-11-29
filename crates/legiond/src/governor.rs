//! Holds the fans to the configured mode.
//!
//! Because a fixed fan speed is not overridden by firmware, the governor owns
//! cooling whenever it has set one. It therefore keeps two promises: it never
//! leaves a fixed speed behind when it stops ([`FanGovernor::release`]), and
//! it decides from the hottest component it can see — the CPU package, and
//! the discrete GPU when that is awake.

use legion_config::fancurve::{self, Curve};
use legion_config::FanMode;
use legion_hal::{fans, gpu, thermal};

/// Below this change a new speed is not worth a write; the curve is
/// continuous and would otherwise rewrite every tick as a degree comes and
/// goes.
const MIN_STEP_RPM: u64 = 200;

/// Weight of each new reading in the smoothed temperature. With a 2 s tick
/// this is a time constant of about 8 s: long enough that a compile's
/// sub-second spike to 90 C does not make the fans howl, short enough to
/// follow real sustained load. The emergency check never uses the smoothed
/// value — it reads the instantaneous one.
const SMOOTHING: f64 = 0.2;

pub struct FanGovernor {
    mode: FanMode,
    /// What this process last wrote, if anything.
    current: Option<u64>,
    /// Smoothed hottest temperature the curve follows.
    smoothed: Option<f64>,
    /// Whether this process ever tried to write a speed, even one that failed
    /// half way: then the fans must be handed back on the way out.
    touched: bool,
    fan_max: u64,
    dry_run: bool,
}

/// Hottest reading worth cooling for, and the parts it came from. `None`
/// means a component that matters could not be read — the CPU, or a GPU that
/// is awake — which the curve treats as "run at maximum".
fn hottest() -> (Option<f64>, Option<f64>, gpu::Temperature) {
    let cpu = thermal::package_temp_c();
    let gpu = gpu::temperature();
    let hot = match (cpu, gpu) {
        (None, _) | (_, gpu::Temperature::Unknown) => None,
        (Some(c), gpu::Temperature::Celsius(g)) => Some(c.max(g)),
        (Some(c), gpu::Temperature::Idle) => Some(c),
    };
    (hot, cpu, gpu)
}

/// The next smoothed temperature. At or above the emergency threshold it
/// jumps to the reading: otherwise, the moment the instantaneous value dipped
/// a degree under the threshold, the curve would go back to a smoothed value
/// still lagging far below it, and the fans would hunt between maximum and
/// middle speed while the machine sits at its hottest.
fn smooth(prev: Option<f64>, hot: Option<f64>) -> Option<f64> {
    match (prev, hot) {
        (_, Some(h)) if h >= fancurve::EMERGENCY_C => Some(h),
        (Some(s), Some(h)) => Some(s + SMOOTHING * (h - s)),
        (None, Some(h)) => Some(h),
        (s, None) => s,
    }
}

impl FanGovernor {
    pub fn new(mode: FanMode, dry_run: bool) -> Self {
        let list = fans::fans();
        let fan_max = list.iter().filter_map(|f| f.max).min().unwrap_or(0);

        let mode = match mode {
            FanMode::Curve(c) if list.is_empty() || fan_max == 0 => {
                eprintln!("fans: no controllable fans found, curve ignored");
                let _ = c;
                FanMode::Auto
            }
            FanMode::Curve(c) => match c.check_against(fan_max) {
                Ok(()) => FanMode::Curve(c),
                Err(e) => {
                    eprintln!("fans: unsafe curve, staying on firmware auto: {e}");
                    FanMode::Auto
                }
            },
            other => other,
        };
        match &mode {
            FanMode::Auto => println!("fans: firmware auto"),
            FanMode::Max => println!("fans: held at maximum ({fan_max} rpm)"),
            FanMode::Curve(c) => println!(
                "fans: curve {} (full speed by {} C, emergency at {} C)",
                describe(c),
                fancurve::FULL_BY_C,
                fancurve::EMERGENCY_C
            ),
        }
        Self {
            mode,
            current: None,
            smoothed: None,
            touched: false,
            fan_max,
            dry_run,
        }
    }

    /// Short name of the mode actually in force (an unsafe curve has already
    /// fallen back to auto by the time this is asked).
    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            FanMode::Auto => "auto",
            FanMode::Max => "max",
            FanMode::Curve(_) => "curve",
        }
    }

    fn write(&mut self, rpm: u64, why: &str) {
        self.touched = true;
        if self.dry_run {
            println!("fans: would set {rpm} rpm ({why})");
            self.current = Some(rpm);
            return;
        }
        match legion_apply::fans::all_fixed(rpm) {
            Ok(_) => {
                println!("fans: {rpm} rpm ({why})");
                self.current = Some(rpm);
            }
            Err(e) => eprintln!("fans: {e}"),
        }
    }

    /// Whether the hardware still holds what this process wrote. The EC resets
    /// fans to auto on reboot, and anything else might write them too.
    fn drifted(&self) -> bool {
        let Some(want) = self.current else {
            return false;
        };
        fans::fans()
            .iter()
            .any(|f| f.target.is_some_and(|t| t != f.snap(want)))
    }

    pub fn tick(&mut self) {
        match self.mode.clone() {
            FanMode::Auto => {}
            FanMode::Max => {
                if self.current.is_none() || self.drifted() {
                    self.write(self.fan_max, "held at maximum");
                }
            }
            FanMode::Curve(curve) => self.tick_curve(&curve),
        }
    }

    fn tick_curve(&mut self, curve: &Curve) {
        let (hot, cpu, gpu) = hottest();
        self.smoothed = smooth(self.smoothed, hot);
        let emergency = hot.is_none_or_emergency();
        // The curve follows the smoothed value; danger is judged on the raw one.
        let basis = if emergency { hot } else { self.smoothed };
        let prev = self.current.unwrap_or(0);
        let want = fancurve::decide(curve, basis, prev, self.fan_max);
        let snapped = fans::fans().first().map(|f| f.snap(want)).unwrap_or(want);
        let first = self.current.is_none();
        let big_enough = prev.abs_diff(snapped) >= MIN_STEP_RPM;
        if first || big_enough || emergency && snapped != prev || self.drifted() {
            use gpu::Temperature as G;
            let why = match (hot, cpu, gpu) {
                (None, None, _) => "CPU temperature unreadable, running at maximum".to_string(),
                (None, _, _) => {
                    "GPU is awake but its temperature cannot be read, running at maximum"
                        .to_string()
                }
                (Some(h), _, _) if h >= fancurve::EMERGENCY_C => {
                    format!("EMERGENCY {h:.0} C, running at maximum")
                }
                (Some(_), Some(c), G::Celsius(g)) => format!(
                    "{:.0} C smoothed — cpu {c:.0}, gpu {g:.0}",
                    self.smoothed.unwrap_or(c)
                ),
                (Some(_), Some(c), _) => {
                    format!("{:.0} C smoothed — cpu {c:.0}", self.smoothed.unwrap_or(c))
                }
                (Some(h), None, _) => format!("{h:.0} C"),
            };
            self.write(snapped, &why);
        }
    }

    /// Gives the fans back to the firmware. Called on every way out.
    pub fn release(&mut self) {
        if !self.touched {
            return;
        }
        if self.dry_run {
            println!("fans: would return to firmware auto");
            return;
        }
        match legion_apply::fans::all_auto() {
            Ok(()) => println!("fans: returned to firmware auto"),
            Err(e) => eprintln!("fans: could not return to auto: {e}"),
        }
        self.current = None;
        self.touched = false;
    }
}

trait Emergency {
    fn is_none_or_emergency(&self) -> bool;
}

impl Emergency for Option<f64> {
    fn is_none_or_emergency(&self) -> bool {
        !matches!(self, Some(t) if *t < fancurve::EMERGENCY_C)
    }
}

fn describe(c: &Curve) -> String {
    c.points
        .iter()
        .map(|(t, r)| format!("{t:.0}:{r}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emergency_holds_maximum_while_cooling_down() {
        let curve = Curve::parse("50:1700 60:2400 70:3200 80:4300 85:5300").unwrap();
        // A load step: the smoothed value lags far behind the reading.
        let mut s = smooth(Some(70.0), Some(91.0));
        assert_eq!(s, Some(91.0), "an emergency reading is taken as is");
        // A degree under the threshold the fans must not drop to mid speed.
        s = smooth(s, Some(89.0));
        assert_eq!(fancurve::decide(&curve, s, 5300, 5300), 5300);
    }

    #[test]
    fn ordinary_readings_are_smoothed() {
        let s = smooth(Some(60.0), Some(80.0)).unwrap();
        assert!((s - 64.0).abs() < 1e-9);
        assert_eq!(smooth(Some(60.0), None), Some(60.0));
    }
}
