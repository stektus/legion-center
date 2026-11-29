//! Writing power limits.
//!
//! This is the only crate in the project that writes to hardware, and it is
//! built around three rules:
//!
//! 1. A requested value is clamped to the bounds the machine itself declares
//!    (see [`legion_hal::bounds`]). Constants from another model never apply.
//! 2. Every write is read back. Firmware can silently ignore a value, and a
//!    tool that reports success without checking is worse than no tool.
//! 3. The previous values are captured first, so a caller can always restore.
//!
//! The thermal trip point and PROCHOT are never touched by anything here.

pub mod battery;
pub mod fans;

use legion_hal::bounds::PowerBounds;
use legion_hal::power_supply::PowerSupply;
use legion_hal::rapl::{self, Zone};
use std::fmt;
use std::fs;
use std::io;

#[derive(Debug)]
pub enum ApplyError {
    /// No enabled package zone to write to.
    NoZone,
    /// Writing needs root; the sysfs files are owned by root.
    NeedsRoot(io::Error),
    /// Running on battery and the caller did not ask to override that.
    OnBattery,
    Io(io::Error),
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::NoZone => write!(f, "no enabled package RAPL zone to write to"),
            ApplyError::NeedsRoot(e) => write!(f, "cannot write power limits: {e} (run as root)"),
            ApplyError::OnBattery => write!(
                f,
                "machine is on battery; raising a power limit here drains the pack fast"
            ),
            ApplyError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ApplyError {}

/// What the caller asked for, in watts.
#[derive(Debug, Clone, Copy, Default)]
pub struct Request {
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
}

/// What will actually be written, with a note for every adjustment made.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
    pub notes: Vec<String>,
}

/// Limits as read from the hardware at a moment in time.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub pl1_w: Option<f64>,
    pub pl2_w: Option<f64>,
}

impl fmt::Display for Limits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let one = |v: Option<f64>| match v {
            Some(w) => format!("{w:.0} W"),
            None => "-".to_string(),
        };
        write!(f, "PL1 {}  PL2 {}", one(self.pl1_w), one(self.pl2_w))
    }
}

pub struct Applier {
    zone: Zone,
}

impl Applier {
    /// Binds to the package zone that is actually enforced.
    pub fn new() -> Result<Self, ApplyError> {
        let zones = rapl::zones();
        let zone = rapl::binding_package_zone(&zones)
            .cloned()
            .ok_or(ApplyError::NoZone)?;
        Ok(Self { zone })
    }

    pub fn zone_id(&self) -> &str {
        &self.zone.id
    }

    fn path(&self, index: usize) -> std::path::PathBuf {
        self.zone
            .path
            .join(format!("constraint_{index}_power_limit_uw"))
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.zone
            .constraints
            .iter()
            .find(|c| c.name.as_deref() == Some(name))
            .map(|c| c.index)
    }

    /// Current limits, straight from sysfs.
    pub fn read(&self) -> Limits {
        let one = |name: &str| {
            self.index_of(name)
                .and_then(|i| legion_hal::sysfs::opt_u64(self.path(i)))
                .map(|uw| uw as f64 / 1e6)
        };
        Limits {
            pl1_w: one("long_term"),
            pl2_w: one("short_term"),
        }
    }

    /// Turns a request into what is safe to write here, explaining each change.
    pub fn plan(&self, req: Request, bounds: &PowerBounds) -> Plan {
        let mut plan = Plan::default();
        let current = self.read();

        let clamp = |value: f64,
                     max: &Option<legion_hal::bounds::Bound>,
                     min: &Option<legion_hal::bounds::Bound>,
                     label: &str,
                     notes: &mut Vec<String>| {
            let mut v = value;
            if let Some(b) = max {
                if v > b.watts {
                    notes.push(format!(
                        "{label} {v:.0} W exceeds {:.0} W allowed by {}, using that",
                        b.watts, b.source
                    ));
                    v = b.watts;
                }
            }
            if let Some(b) = min {
                if v < b.watts {
                    notes.push(format!(
                        "{label} {v:.0} W is below the {:.0} W floor from {}, using that",
                        b.watts, b.source
                    ));
                    v = b.watts;
                }
            }
            v
        };

        // Not a number, infinite, zero or negative is never a power limit, and
        // NaN would slip past every comparison below.
        let sane = |v: Option<f64>, label: &str, notes: &mut Vec<String>| match v {
            Some(w) if !(w.is_finite() && w > 0.0) => {
                notes.push(format!(
                    "{label} {w} is not a usable number of watts, ignored"
                ));
                None
            }
            other => other,
        };
        let req = Request {
            pl1_w: sane(req.pl1_w, "PL1", &mut plan.notes),
            pl2_w: sane(req.pl2_w, "PL2", &mut plan.notes),
        };

        if let Some(v) = req.pl1_w {
            plan.pl1_w = Some(clamp(
                v,
                &bounds.pl1_max,
                &bounds.pl1_min,
                "PL1",
                &mut plan.notes,
            ));
        }
        if let Some(v) = req.pl2_w {
            plan.pl2_w = Some(clamp(
                v,
                &bounds.pl2_max,
                &bounds.pl2_min,
                "PL2",
                &mut plan.notes,
            ));
        }

        // PL2 is the short burst ceiling and is meaningless below the sustained
        // limit. The firmware on this machine ships it that way, which is what
        // holds the package down; do not reproduce that mistake.
        let pl1 = plan.pl1_w.or(current.pl1_w);
        let pl2 = plan.pl2_w.or(current.pl2_w);
        if let (Some(a), Some(b)) = (pl1, pl2) {
            if b < a {
                plan.notes.push(format!(
                    "PL2 {b:.0} W is below PL1 {a:.0} W, which would cap the burst below the \
                     sustained limit; raising PL2 to {a:.0} W"
                ));
                plan.pl2_w = Some(a);
                // A firmware whose PL1 ceiling is above its PL2 ceiling would
                // now have PL2 over its own maximum; bring both down to it.
                if let Some(max) = &bounds.pl2_max {
                    if a > max.watts {
                        plan.notes.push(format!(
                            "PL2 cannot exceed {:.0} W ({}); PL1 lowered to match",
                            max.watts, max.source
                        ));
                        plan.pl1_w = Some(max.watts);
                        plan.pl2_w = Some(max.watts);
                    }
                }
            }
        }

        plan
    }

    /// Writes the plan and reads the result back. The returned limits are what
    /// the hardware reports afterwards, not what was requested.
    pub fn apply(&self, plan: &Plan, allow_battery: bool) -> Result<Limits, ApplyError> {
        if !allow_battery && !PowerSupply::read().on_mains {
            return Err(ApplyError::OnBattery);
        }

        // Raise the ceiling before the floor and lower the floor before the
        // ceiling, so the pair is never momentarily inconsistent.
        let current = self.read();
        let raising = match (plan.pl1_w, current.pl1_w) {
            (Some(new), Some(old)) => new > old,
            _ => true,
        };
        let order: [(&str, Option<f64>); 2] = if raising {
            [("short_term", plan.pl2_w), ("long_term", plan.pl1_w)]
        } else {
            [("long_term", plan.pl1_w), ("short_term", plan.pl2_w)]
        };

        for (name, value) in order {
            let Some(watts) = value else { continue };
            // The last line of defence: whatever the caller did, never write a
            // value that is not a positive, finite number of watts.
            if !(watts.is_finite() && watts > 0.0) {
                return Err(ApplyError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("refusing to write {watts} W as {name}"),
                )));
            }
            let Some(index) = self.index_of(name) else {
                continue;
            };
            let uw = (watts * 1e6).round() as u64;
            fs::write(self.path(index), uw.to_string()).map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    ApplyError::NeedsRoot(e)
                } else {
                    ApplyError::Io(e)
                }
            })?;
        }

        Ok(self.read())
    }

    /// Restores previously captured limits. Used to undo a test.
    pub fn restore(&self, limits: &Limits) -> Result<Limits, ApplyError> {
        let plan = Plan {
            pl1_w: limits.pl1_w,
            pl2_w: limits.pl2_w,
            notes: Vec::new(),
        };
        self.apply(&plan, true)
    }
}

/// Did the hardware accept what was asked, within rounding?
pub fn accepted(plan: &Plan, after: &Limits) -> bool {
    let ok = |want: Option<f64>, got: Option<f64>| match (want, got) {
        (Some(w), Some(g)) => (w - g).abs() < 1.0,
        (Some(_), None) => false,
        (None, _) => true,
    };
    ok(plan.pl1_w, after.pl1_w) && ok(plan.pl2_w, after.pl2_w)
}
