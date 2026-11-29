//! One line per hardware mode, so the file reads like the thing it describes.
//!
//! ```text
//! # mode      = PL1 PL2   (watts, sustained then burst)
//! balanced    = 70 100
//! performance = 90 120
//! ```
//!
//! A mode with no line is left alone. That matters: it means a half-filled
//! config degrades into "do nothing here" instead of into a wrong value.

use crate::fancurve::Curve;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeLimits {
    pub pl1_w: f64,
    pub pl2_w: f64,
}

/// What the daemon does with the fans.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum FanMode {
    /// Leave them to the firmware. The default, and always safe.
    #[default]
    Auto,
    /// Full speed, held until changed.
    Max,
    /// Follow a temperature curve, under the daemon's safety rules.
    Curve(Curve),
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub modes: BTreeMap<String, ModeLimits>,
    pub fan: FanMode,
    /// Charging policy to apply at start, as given (`fast`, `long-life`, ...).
    pub charge: Option<String>,
    /// Lines that could not be understood, reported rather than ignored.
    pub problems: Vec<String>,
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self::parse(&fs::read_to_string(path)?))
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Config::default();
        let mut fan_word: Option<(usize, String)> = None;
        let mut curve: Option<Curve> = None;
        for (n, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((mode, values)) = line.split_once('=') else {
                cfg.problems
                    .push(format!("line {}: expected 'mode = PL1 PL2'", n + 1));
                continue;
            };
            match mode.trim() {
                "fan" => {
                    fan_word = Some((n + 1, values.trim().to_string()));
                    continue;
                }
                "curve" => {
                    match Curve::parse(values) {
                        Ok(c) => curve = Some(c),
                        Err(e) => cfg.problems.push(format!("line {}: curve: {e}", n + 1)),
                    }
                    continue;
                }
                "charge" => {
                    cfg.charge = Some(values.trim().to_string());
                    continue;
                }
                _ => {}
            }
            let nums: Vec<&str> = values.split_whitespace().collect();
            if nums.len() != 2 {
                cfg.problems.push(format!(
                    "line {}: expected two numbers, got {}",
                    n + 1,
                    nums.len()
                ));
                continue;
            }
            let watts = |s: &str| s.parse::<f64>().ok().filter(|w| w.is_finite() && *w > 0.0);
            match (watts(nums[0]), watts(nums[1])) {
                (Some(pl1), Some(pl2)) => {
                    cfg.modes.insert(
                        mode.trim().to_string(),
                        ModeLimits {
                            pl1_w: pl1,
                            pl2_w: pl2,
                        },
                    );
                }
                _ => cfg.problems.push(format!(
                    "line {}: '{}' is not two positive numbers of watts",
                    n + 1,
                    values.trim()
                )),
            }
        }
        cfg.fan = match fan_word {
            None => FanMode::Auto,
            Some((_, w)) if w == "auto" => FanMode::Auto,
            Some((_, w)) if w == "max" => FanMode::Max,
            Some((n, w)) if w == "curve" => match curve {
                Some(c) => FanMode::Curve(c),
                None => {
                    cfg.problems.push(format!(
                        "line {n}: fan = curve needs a valid 'curve = ...' line; staying on auto"
                    ));
                    FanMode::Auto
                }
            },
            Some((n, w)) => {
                cfg.problems.push(format!(
                    "line {n}: fan must be auto, max or curve, not '{w}'"
                ));
                FanMode::Auto
            }
        };
        cfg
    }

    pub fn for_mode(&self, mode: &str) -> Option<ModeLimits> {
        self.modes.get(mode).copied()
    }

    /// Where a higher mode is given less than a lower one. See
    /// [`order_warnings`].
    pub fn order_warnings(&self) -> Vec<String> {
        let levels: Vec<_> = LADDER
            .iter()
            .map(|(mode, name)| (*name, self.for_mode(mode)))
            .collect();
        order_warnings(&levels)
    }
}

/// Lenovo's modes from the lowest to the highest, with the names its own
/// software and documentation use. Each one is meant to allow at least as much
/// as the one before it: Fn+Q steps up through them, and the firmware itself
/// raises the graphics card's limit at every step. `custom` is not on the
/// ladder, it is the person's own setting.
pub const LADDER: [(&str, &str); 4] = [
    ("low-power", "Quiet"),
    ("balanced", "Balanced"),
    ("performance", "Performance"),
    ("max-power", "Extreme"),
];

/// Warns where a mode gets a lower sustained or burst limit than a mode below
/// it, given `(name, limits)` from the lowest mode up. A mode without limits is
/// left to the firmware and is skipped. Such a config is allowed, it is only
/// easy to misread: the mode called Performance would be the slower one.
pub fn order_warnings(levels: &[(&str, Option<ModeLimits>)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut below: Option<(&str, ModeLimits)> = None;
    for (name, limits) in levels {
        let Some(l) = limits else { continue };
        if let Some((lo_name, lo)) = below {
            if l.pl1_w < lo.pl1_w || l.pl2_w < lo.pl2_w {
                out.push(format!(
                    "{name} ({}/{} W) is set below {lo_name} ({}/{} W); \
                     Lenovo's modes go up from Quiet to Performance, so here a step up would lower the processor's power",
                    l.pl1_w, l.pl2_w, lo.pl1_w, lo.pl2_w
                ));
            }
        }
        // Compare with the highest limits seen so far, so one low mode in the
        // middle does not hide the next one being lower than the first.
        below = match below {
            Some((n, lo)) if lo.pl1_w >= l.pl1_w && lo.pl2_w >= l.pl2_w => Some((n, lo)),
            _ => Some((name, *l)),
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonsense_watts_are_refused() {
        for bad in ["NaN NaN", "inf 100", "-5 100", "0 100", "70 nan"] {
            let cfg = Config::parse(&format!("balanced = {bad}\n"));
            assert!(cfg.for_mode("balanced").is_none(), "{bad} was accepted");
            assert_eq!(cfg.problems.len(), 1, "{bad}");
        }
    }

    #[test]
    fn fan_defaults_to_auto_and_parses_curve() {
        assert_eq!(Config::parse("balanced = 70 100").fan, FanMode::Auto);
        assert_eq!(Config::parse("fan = max").fan, FanMode::Max);
        let c = Config::parse("fan = curve\ncurve = 50:1700 85:5300");
        assert!(matches!(c.fan, FanMode::Curve(_)));
        assert!(c.problems.is_empty());
    }

    #[test]
    fn curve_without_points_falls_back_to_auto() {
        let c = Config::parse("fan = curve");
        assert_eq!(c.fan, FanMode::Auto);
        assert_eq!(c.problems.len(), 1);
    }

    #[test]
    fn parses_modes_and_ignores_comments() {
        let c = Config::parse("# comment\nbalanced = 70 100\n\nperformance=90 120 # trailing\n");
        assert_eq!(c.modes.len(), 2);
        assert_eq!(
            c.for_mode("balanced"),
            Some(ModeLimits {
                pl1_w: 70.0,
                pl2_w: 100.0
            })
        );
        assert_eq!(
            c.for_mode("performance"),
            Some(ModeLimits {
                pl1_w: 90.0,
                pl2_w: 120.0
            })
        );
        assert!(c.problems.is_empty());
    }

    #[test]
    fn reports_bad_lines_instead_of_guessing() {
        let c = Config::parse("balanced = 70\nperformance = a b\nnonsense\n");
        assert!(c.modes.is_empty());
        assert_eq!(c.problems.len(), 3);
    }

    #[test]
    fn modes_out_of_order_are_warned_about() {
        let fine = Config::parse(
            "low-power = 50 60\nbalanced = 70 100\nperformance = 90 100\nmax-power = 90 100\n",
        );
        assert!(fine.order_warnings().is_empty());

        let inverted = Config::parse(
            "low-power = 50 60\nbalanced = 70 100\nperformance = 50 60\ncustom = 50 60\n",
        );
        let w = inverted.order_warnings();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("Performance (50/60 W) is set below Balanced (70/100 W)"));

        // A lower burst alone is enough, and a mode left to the firmware is
        // skipped rather than read as zero.
        let burst = Config::parse("low-power = 50 60\nperformance = 70 55\n");
        assert_eq!(burst.order_warnings().len(), 1);

        // One low mode in the middle does not hide the next being lower than
        // the first.
        let dip = Config::parse("low-power = 70 100\nbalanced = 50 60\nperformance = 60 80\n");
        assert_eq!(dip.order_warnings().len(), 2);

        // custom is the person's own and never compared.
        assert!(Config::parse("performance = 90 100\ncustom = 50 60\n")
            .order_warnings()
            .is_empty());
    }

    #[test]
    fn unknown_mode_is_simply_absent() {
        let c = Config::parse("balanced = 70 100");
        assert_eq!(c.for_mode("max-power"), None);
    }
}
