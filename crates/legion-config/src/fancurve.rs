//! A temperature-to-speed curve, held by the daemon.
//!
//! The firmware will not override a fixed fan speed, so whatever runs a curve
//! takes over cooling. The rules below are therefore not configurable:
//!
//! * The curve must reach full speed at or below [`FULL_BY_C`]. A curve that
//!   tops out lower is rejected and the fans stay on firmware auto.
//! * At [`EMERGENCY_C`] or above, every fan goes to maximum, whatever the
//!   curve says.
//! * If a temperature cannot be read, the answer is maximum, not a guess.
//! * Speed drops only when the temperature has fallen [`HYSTERESIS_C`] below
//!   the point that raised it, so the fans do not hunt.

pub const FULL_BY_C: f64 = 85.0;
pub const EMERGENCY_C: f64 = 90.0;
pub const HYSTERESIS_C: f64 = 3.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    /// (degrees C, rpm), temperatures strictly increasing.
    pub points: Vec<(f64, u64)>,
}

impl Curve {
    /// `"50:1700 60:2400 70:3200 80:4300 85:5300"`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut points = Vec::new();
        for tok in text.split_whitespace() {
            let (t, r) = tok
                .split_once(':')
                .ok_or_else(|| format!("'{tok}' is not temperature:rpm"))?;
            let t: f64 = t
                .parse()
                .ok()
                .filter(|t: &f64| t.is_finite())
                .ok_or_else(|| format!("'{t}' is not a temperature"))?;
            let r: u64 = r.parse().map_err(|_| format!("'{r}' is not an rpm"))?;
            points.push((t, r));
        }
        if points.len() < 2 {
            return Err("a curve needs at least two points".into());
        }
        for w in points.windows(2) {
            if w[1].0 <= w[0].0 {
                return Err(format!(
                    "temperatures must rise: {} then {}",
                    w[0].0, w[1].0
                ));
            }
            if w[1].1 < w[0].1 {
                return Err(format!(
                    "speed must not fall as it gets hotter: {} then {}",
                    w[0].1, w[1].1
                ));
            }
        }
        Ok(Curve { points })
    }

    /// Checks the curve against the fans it will drive. Returns why it is
    /// unsafe, if it is.
    pub fn check_against(&self, fan_max: u64) -> Result<(), String> {
        let reaches_full = self
            .points
            .iter()
            .any(|&(t, r)| t <= FULL_BY_C && r >= fan_max);
        if !reaches_full {
            return Err(format!(
                "the curve must reach full speed ({fan_max} rpm) by {FULL_BY_C} C; \
                 a fixed speed is not overridden by firmware"
            ));
        }
        Ok(())
    }

    /// Speed for a temperature, by linear interpolation between points.
    pub fn at(&self, temp: f64) -> u64 {
        let first = self.points[0];
        if temp <= first.0 {
            return first.1;
        }
        for w in self.points.windows(2) {
            let (t0, r0) = w[0];
            let (t1, r1) = w[1];
            if temp <= t1 {
                let k = (temp - t0) / (t1 - t0);
                return (r0 as f64 + k * (r1 as f64 - r0 as f64)).round() as u64;
            }
        }
        self.points[self.points.len() - 1].1
    }
}

/// Decides the next speed. `current` is what is set now; `fan_max` the
/// ceiling. `temp` is the hottest reading, or `None` if it could not be read.
pub fn decide(curve: &Curve, temp: Option<f64>, current: u64, fan_max: u64) -> u64 {
    let Some(t) = temp else {
        return fan_max;
    };
    if t >= EMERGENCY_C {
        return fan_max;
    }
    let want = curve.at(t);
    if want >= current {
        return want;
    }
    // Going down: only if it would still be lower a few degrees hotter.
    let with_margin = curve.at(t + HYSTERESIS_C);
    if with_margin < current {
        with_margin.max(want)
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c() -> Curve {
        Curve::parse("50:1700 60:2400 70:3200 80:4300 85:5300").unwrap()
    }

    #[test]
    fn interpolates_and_clamps() {
        let c = c();
        assert_eq!(c.at(30.0), 1700);
        assert_eq!(c.at(55.0), 2050);
        assert_eq!(c.at(85.0), 5300);
        assert_eq!(c.at(99.0), 5300);
    }

    #[test]
    fn rejects_bad_shapes() {
        assert!(Curve::parse("50:1700").is_err());
        assert!(Curve::parse("60:2000 50:2500").is_err());
        assert!(Curve::parse("50:3000 60:2000").is_err());
        assert!(Curve::parse("50:x").is_err());
    }

    #[test]
    fn curve_that_never_reaches_full_speed_is_unsafe() {
        let lazy = Curve::parse("50:1700 90:3000").unwrap();
        assert!(lazy.check_against(5300).is_err());
        assert!(c().check_against(5300).is_ok());
    }

    #[test]
    fn emergency_and_unreadable_mean_full_speed() {
        assert_eq!(decide(&c(), Some(91.0), 1700, 5300), 5300);
        assert_eq!(decide(&c(), None, 1700, 5300), 5300);
    }

    #[test]
    fn rises_at_once_but_falls_only_past_hysteresis() {
        let c = c();
        assert_eq!(decide(&c, Some(70.0), 1700, 5300), 3200);
        // One degree cooler is not enough to drop.
        assert_eq!(decide(&c, Some(69.0), 3200, 5300), 3200);
        // Well below: it drops.
        assert!(decide(&c, Some(60.0), 3200, 5300) < 3200);
    }
}
