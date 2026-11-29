//! The Tune page: power limits per mode, and the fan mode and curve.
//!
//! Every range comes from the machine. The sliders cannot leave what the
//! firmware declares, burst cannot drop below sustained, and the fan curve's
//! last point is pinned to full speed — the same rules `legionc` enforces when
//! it installs the result. Where the machine declares no power bounds, or has
//! no fans to control, the page offers nothing to change there.
//!
//! Only the lines that were changed are written, onto the installed file as
//! it is at that moment, so comments and everything else survive.

use crate::{style, Message, Outcome};
use iced::widget::{button, column, container, row, slider, space, text};
use iced::{Alignment, Color, Element, Length};
use legion_config::{edit, Config, FanMode, ModeLimits};
use legion_hal::bounds::PowerBounds;
use legion_hal::firmware::FirmwareAttributes;

/// The modes Fn+Q cycles through, in its order. `max-power` and `custom` are
/// written with the Performance values, as they are not reachable by the key.
pub const MODES: [(&str, &str, Color); 3] = [
    ("low-power", "Quiet", style::QUIET),
    ("balanced", "Balanced", style::BALANCED),
    ("performance", "Performance", style::PERFORMANCE),
];

/// Fixed temperatures of the curve's points. The last one is where the curve
/// must already be at full speed.
pub const CURVE_TEMPS: [f64; 5] = [50.0, 60.0, 70.0, 78.0, 85.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanChoice {
    Auto,
    Max,
    Curve,
}

#[derive(Debug, Clone)]
pub struct Bounds {
    pub pl1: (f64, f64),
    pub pl2: (f64, f64),
    pub fan: (f64, f64),
    /// The firmware declared all four power bounds. Without them the window
    /// does not offer power limits at all: it has no range it could trust.
    pub power_known: bool,
    /// There are fans to control, and their declared ranges overlap.
    pub fans_known: bool,
}

impl Bounds {
    pub fn read() -> Self {
        let b = PowerBounds::read(&FirmwareAttributes::read());
        let fans = legion_hal::fans::fans();
        let fan_min = fans.iter().filter_map(|f| f.min).max();
        let fan_max = fans.iter().filter_map(|f| f.max).min();
        let fan = match (fan_min, fan_max) {
            (Some(lo), Some(hi)) if lo < hi => Some((lo as f64, hi as f64)),
            _ => None,
        };
        let power = match (&b.pl1_min, &b.pl1_max, &b.pl2_min, &b.pl2_max) {
            (Some(a), Some(b1), Some(c), Some(d)) if a.watts <= b1.watts && c.watts <= d.watts => {
                Some(((a.watts, b1.watts), (c.watts, d.watts)))
            }
            _ => None,
        };
        // Placeholders are never shown or written when the flag is false;
        // they only keep the arithmetic below well defined.
        let ((pl1, pl2), power_known) = match power {
            Some(p) => (p, true),
            None => (((1.0, 2.0), (1.0, 2.0)), false),
        };
        let (fan, fans_known) = match fan {
            Some(f) => (f, true),
            None => ((0.0, 100.0), false),
        };
        Self {
            pl1,
            pl2,
            fan,
            power_known,
            fans_known,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Draft {
    /// The installed file's text when the page was loaded.
    pub base: String,
    /// (sustained, burst) per entry of [`MODES`].
    pub limits: [(f64, f64); 3],
    /// Which modes have a line in the file. A mode without one is left to the
    /// firmware, and stays so unless its sliders are moved.
    pub present: [bool; 3],
    pub fan: FanChoice,
    /// rpm per entry of [`CURVE_TEMPS`].
    pub curve: [f64; 5],
    /// What the person changed. Only these lines are written, so Apply never
    /// rewrites a line nobody touched — a hand-written curve, a mode left to
    /// the firmware, a custom value for `max-power`.
    pub touched: [bool; 3],
    pub fan_touched: bool,
    pub curve_touched: bool,
    pub dirty: bool,
}

impl Draft {
    pub fn load(bounds: &Bounds) -> Self {
        let base = std::fs::read_to_string(crate::data::config_path()).unwrap_or_default();
        Self::from_text(&base, bounds)
    }

    pub fn from_text(base: &str, bounds: &Bounds) -> Self {
        let cfg = Config::parse(base);
        let mut limits = [(bounds.pl1.0, bounds.pl2.0); 3];
        let mut present = [false; 3];
        for (i, (mode, _, _)) in MODES.iter().enumerate() {
            if let Some(l) = cfg.for_mode(mode) {
                limits[i] = (l.pl1_w, l.pl2_w);
                present[i] = true;
            }
        }
        let (fan, curve) = match &cfg.fan {
            FanMode::Auto => (FanChoice::Auto, default_curve(bounds)),
            FanMode::Max => (FanChoice::Max, default_curve(bounds)),
            FanMode::Curve(c) => (
                FanChoice::Curve,
                CURVE_TEMPS.map(|t| snap(c.at(t) as f64, bounds)),
            ),
        };
        let mut d = Self {
            base: base.to_string(),
            limits,
            present,
            fan,
            curve,
            touched: [false; 3],
            fan_touched: false,
            curve_touched: false,
            dirty: false,
        };
        d.curve[4] = bounds.fan.1;
        d
    }

    /// Moves the sustained limit; the burst limit follows it up when needed,
    /// within its own range.
    pub fn set_pl1(&mut self, i: usize, v: f64, b: &Bounds) {
        let v = v.round().clamp(b.pl1.0, b.pl1.1);
        let (pl1, pl2) = &mut self.limits[i];
        *pl1 = v;
        if *pl2 < *pl1 {
            *pl2 = pl1.min(b.pl2.1);
            *pl1 = pl1.min(*pl2);
        }
        self.mark(i);
    }

    /// Moves the burst limit; the sustained limit follows it down when needed,
    /// never below its own floor.
    pub fn set_pl2(&mut self, i: usize, v: f64, b: &Bounds) {
        let v = v.round().clamp(b.pl2.0, b.pl2.1);
        let (pl1, pl2) = &mut self.limits[i];
        *pl2 = v;
        if *pl1 > *pl2 {
            *pl1 = pl2.max(b.pl1.0);
            *pl2 = pl2.max(*pl1);
        }
        self.mark(i);
    }

    /// Where the sliders give a higher mode less than a lower one. Modes left
    /// to the firmware are skipped, as the config check does.
    pub fn order_warnings(&self) -> Vec<String> {
        let levels: Vec<_> = MODES
            .iter()
            .enumerate()
            .map(|(i, (_, title, _))| {
                let (pl1, pl2) = self.limits[i];
                let set = self.present[i] || self.touched[i];
                (
                    *title,
                    set.then_some(ModeLimits {
                        pl1_w: pl1,
                        pl2_w: pl2,
                    }),
                )
            })
            .collect();
        legion_config::order_warnings(&levels)
    }

    fn mark(&mut self, i: usize) {
        self.touched[i] = true;
        self.dirty = true;
    }

    /// Moves one point and keeps the curve rising: points to the right never
    /// fall below it, points to the left never rise above it. The last point
    /// stays at full speed.
    pub fn set_point(&mut self, i: usize, v: f64, bounds: &Bounds) {
        if i == self.curve.len() - 1 {
            return;
        }
        let v = snap(v, bounds);
        self.curve[i] = v;
        for j in i + 1..self.curve.len() {
            self.curve[j] = self.curve[j].max(v);
        }
        for j in 0..i {
            self.curve[j] = self.curve[j].min(v);
        }
        self.curve[4] = bounds.fan.1;
        self.curve_touched = true;
        self.dirty = true;
    }

    pub fn set_fan(&mut self, f: FanChoice) {
        self.fan = f;
        self.fan_touched = true;
        self.dirty = true;
    }

    /// The configuration text to install, built on the file as it is now.
    /// The window may have been open for a while, and in the meantime the
    /// charging policy, or a hand edit, may have changed the file; applying
    /// onto the text read at opening would quietly undo that.
    pub fn render_current(&self) -> String {
        let now = std::fs::read_to_string(crate::data::config_path());
        self.render_onto(now.as_deref().unwrap_or(&self.base))
    }

    /// `base` with the lines this draft changed; every other line is kept as
    /// it is.
    pub fn render_onto(&self, base: &str) -> String {
        let mut t = base.to_string();
        for (i, (mode, _, _)) in MODES.iter().enumerate() {
            if self.touched[i] {
                let (a, b) = self.limits[i];
                t = edit::set(&t, mode, &format!("{a:.0} {b:.0}"));
            }
        }
        // The modes Fn+Q cannot reach follow Performance when it is changed.
        if self.touched[2] {
            let (a, b) = self.limits[2];
            for mirror in ["max-power", "custom"] {
                t = edit::set(&t, mirror, &format!("{a:.0} {b:.0}"));
            }
        }
        if self.fan_touched {
            let word = match self.fan {
                FanChoice::Auto => "auto",
                FanChoice::Max => "max",
                FanChoice::Curve => "curve",
            };
            t = edit::set(&t, "fan", word);
        }
        // The curve is written when its points were moved, or when the curve
        // was chosen and the file has no usable one; a hand-written curve that
        // nobody touched stays exactly as written.
        let file_has_curve = matches!(
            Config::parse(&edit::set(&t, "fan", "curve")).fan,
            FanMode::Curve(_)
        );
        if self.curve_touched || (self.fan == FanChoice::Curve && !file_has_curve) {
            let curve = CURVE_TEMPS
                .iter()
                .zip(self.curve.iter())
                .map(|(t, r)| format!("{t:.0}:{r:.0}"))
                .collect::<Vec<_>>()
                .join(" ");
            t = edit::set(&t, "curve", &curve);
        }
        t
    }
}

fn snap(v: f64, b: &Bounds) -> f64 {
    let (lo, hi) = b.fan;
    ((v / 100.0).round() * 100.0).max(lo).min(hi)
}

/// A gentle starting curve that still reaches full speed by 85 C.
fn default_curve(b: &Bounds) -> [f64; 5] {
    let (lo, hi) = b.fan;
    let at = |k: f64| snap(lo + (hi - lo) * k, b);
    [lo, at(0.17), at(0.39), at(0.69), hi]
}

// ------------------------------------------------------------------- view

fn watts_slider<'a>(
    title: &'a str,
    range: (f64, f64),
    value: f64,
    on: impl Fn(f64) -> Message + 'a,
) -> Element<'a, Message> {
    column![
        row![
            text(title).size(12).color(style::MUTED),
            space::horizontal(),
            text(format!("{value:.0} W"))
                .size(14)
                .font(style::semibold()),
        ],
        slider(range.0..=range.1, value, on)
            .step(1.0)
            .style(style::slider_style),
        row![
            text(format!("{:.0}", range.0)).size(10).color(style::FAINT),
            space::horizontal(),
            text(format!("{:.0} W", range.1))
                .size(10)
                .color(style::FAINT),
        ],
    ]
    .spacing(4)
    .into()
}

fn mode_card<'a>(i: usize, d: &'a Draft, b: &'a Bounds) -> Element<'a, Message> {
    let (_, title, colour) = MODES[i];
    let (pl1, pl2) = d.limits[i];
    container(
        column![
            row![
                container(space::horizontal())
                    .width(10)
                    .height(10)
                    .style(move |_| container::Style {
                        background: Some(colour.into()),
                        border: iced::Border {
                            radius: 999.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                text(title).size(18).font(style::bold()),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            if d.present[i] || d.touched[i] {
                text("")
            } else {
                text("Not set: the firmware's own values apply. Move a slider to set it.")
            }
            .size(11)
            .color(style::FAINT),
            watts_slider("Sustained (PL1)", b.pl1, pl1, move |v| Message::Pl1(i, v)),
            watts_slider("Burst (PL2)", b.pl2, pl2, move |v| Message::Pl2(i, v)),
        ]
        .spacing(12),
    )
    .padding(18)
    .width(Length::Fill)
    .style(style::card)
    .into()
}

/// The curve as five bars, so its shape reads at a glance.
fn curve_chart<'a>(d: &'a Draft, b: &'a Bounds) -> Element<'a, Message> {
    const H: f32 = 90.0;
    let mut bars = row![].spacing(10).align_y(Alignment::End);
    for (i, rpm) in d.curve.iter().enumerate() {
        let frac = ((rpm - b.fan.0) / (b.fan.1 - b.fan.0)).clamp(0.0, 1.0) as f32;
        let h = 8.0 + frac * (H - 8.0);
        let colour = if i == 4 {
            style::PERFORMANCE
        } else {
            style::TEXT
        };
        bars = bars.push(
            column![
                text(format!("{rpm:.0}")).size(10).color(style::MUTED),
                container(space::horizontal())
                    .width(Length::Fill)
                    .height(h)
                    .style(move |_| container::Style {
                        background: Some(colour.scale_alpha(0.85).into()),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                text(format!("{:.0} °C", CURVE_TEMPS[i])).size(11),
            ]
            .spacing(4)
            .align_x(Alignment::Center)
            .width(Length::Fill),
        );
    }
    container(bars).height(H + 40.0).into()
}

fn fan_card<'a>(d: &'a Draft, b: &'a Bounds) -> Element<'a, Message> {
    if !b.fans_known {
        return notice(
            "FANS",
            "No fans this program can control were found on this machine.",
        );
    }
    let mut choices = row![].spacing(8);
    for (c, label) in [
        (FanChoice::Auto, "Auto"),
        (FanChoice::Curve, "Curve"),
        (FanChoice::Max, "Max"),
    ] {
        choices = choices.push(
            button(text(label).size(13).font(style::semibold()))
                .padding([6, 16])
                .style(style::chip(d.fan == c))
                .on_press(Message::Fan(c)),
        );
    }
    let explain = match d.fan {
        FanChoice::Auto => "The firmware decides. Quietest, and always safe.",
        FanChoice::Max => "Full speed all the time. Loud, coolest.",
        FanChoice::Curve => {
            "legion-center sets the speed from the hotter of CPU and GPU. \
             Full speed at 85 °C is fixed, and at 90 °C every fan goes to maximum."
        }
    };
    let mut col = column![
        row![
            text("FANS")
                .size(11)
                .font(style::semibold())
                .color(style::MUTED),
            space::horizontal(),
            choices,
        ]
        .align_y(Alignment::Center),
        text(explain).size(13).color(style::MUTED),
    ]
    .spacing(12);

    if d.fan == FanChoice::Curve {
        col = col.push(curve_chart(d, b));
        let mut sliders = row![].spacing(10);
        for i in 0..CURVE_TEMPS.len() {
            let cell: Element<'a, Message> = if i == 4 {
                text("full speed").size(11).color(style::FAINT).into()
            } else {
                slider(b.fan.0..=b.fan.1, d.curve[i], move |v| Message::Point(i, v))
                    .step(100.0)
                    .style(style::slider_style)
                    .into()
            };
            sliders = sliders.push(container(cell).width(Length::Fill));
        }
        col = col.push(sliders);
    }
    container(col)
        .padding(18)
        .width(Length::Fill)
        .style(style::card)
        .into()
}

/// A card that explains why there is nothing to change.
fn notice<'a>(title: &'a str, said: &'a str) -> Element<'a, Message> {
    container(
        column![
            text(title)
                .size(11)
                .font(style::semibold())
                .color(style::MUTED),
            text(said).size(13).color(style::MUTED),
        ]
        .spacing(10),
    )
    .padding(18)
    .width(Length::Fill)
    .style(style::card)
    .into()
}

pub fn view<'a>(
    d: &'a Draft,
    b: &'a Bounds,
    status: &'a Option<Outcome>,
    applying: bool,
    busy: bool,
) -> Element<'a, Message> {
    let modes: Element<'a, Message> = if b.power_known {
        row![mode_card(0, d, b), mode_card(1, d, b), mode_card(2, d, b)]
            .spacing(14)
            .into()
    } else {
        notice(
            "POWER LIMITS",
            "This machine's firmware does not declare the range its power limits may take, \
             so they are not offered here. `legionc bounds` shows what it does declare.",
        )
    };

    let apply = button(
        text(if applying { "Applying…" } else { "Apply" })
            .size(14)
            .font(style::bold()),
    )
    .padding([10, 28])
    .style(style::primary);
    let apply = if d.dirty && !busy {
        apply.on_press(Message::Apply)
    } else {
        apply
    };
    let revert = button(text("Revert").size(14).font(style::semibold()))
        .padding([10, 22])
        .style(style::chip(false));
    let revert = if d.dirty && !busy {
        revert.on_press(Message::Revert)
    } else {
        revert
    };

    let status_line: Element<'a, Message> = match status {
        Some(Outcome::Done(s)) => text(s.clone()).size(13).color(style::GOOD).into(),
        Some(Outcome::Saved(s) | Outcome::Failed(s)) => {
            text(s.clone()).size(13).color(style::WARN).into()
        }
        None => text(
            "Ranges come from this machine's firmware. Higher limits mean more heat and fan noise — \
             try a value with `legionc test` first.",
        )
        .size(12)
        .color(style::FAINT)
        .into(),
    };

    let order: Element<'a, Message> = if b.power_known {
        let w = d.order_warnings();
        if w.is_empty() {
            column![].into()
        } else {
            column(
                w.into_iter()
                    .map(|w| text(w).size(12).color(style::WARN).into()),
            )
            .spacing(4)
            .into()
        }
    } else {
        column![].into()
    };

    column![
        modes,
        order,
        fan_card(d, b),
        row![status_line, space::horizontal(), revert, apply]
            .spacing(12)
            .align_y(Alignment::Center),
    ]
    .spacing(16)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> Bounds {
        Bounds {
            pl1: (50.0, 135.0),
            pl2: (60.0, 195.0),
            fan: (1700.0, 5300.0),
            power_known: true,
            fans_known: true,
        }
    }

    fn draft(text: &str) -> Draft {
        Draft::from_text(text, &bounds())
    }

    #[test]
    fn burst_never_drops_below_sustained() {
        let b = bounds();
        let mut d = draft("performance = 90 100\n");
        d.set_pl1(2, 120.0, &b);
        assert_eq!(d.limits[2], (120.0, 120.0));
        d.set_pl2(2, 80.0, &b);
        assert_eq!(d.limits[2], (80.0, 80.0));
        // Burst pulled to its floor must not drag sustained under its own.
        let tight = Bounds {
            pl1: (70.0, 135.0),
            ..bounds()
        };
        d.set_pl2(2, 60.0, &tight);
        assert_eq!(d.limits[2], (70.0, 70.0));
    }

    #[test]
    fn apply_writes_only_what_was_changed() {
        let b = bounds();
        let text = "balanced = 70 100\nperformance = 90 100\nmax-power = 80 90\n\
                    fan = auto\ncurve = 40:1700 60:3000 85:5300\n";
        let mut d = draft(text);
        assert_eq!(d.present, [false, true, true]);
        d.set_pl1(1, 75.0, &b);
        let out = d.render_onto(text);
        let cfg = Config::parse(&out);
        assert_eq!(cfg.for_mode("balanced").map(|l| l.pl1_w), Some(75.0));
        assert!(
            cfg.for_mode("low-power").is_none(),
            "a mode left to firmware stays so"
        );
        assert_eq!(cfg.for_mode("max-power").map(|l| l.pl1_w), Some(80.0));
        assert!(cfg.for_mode("custom").is_none());
        assert!(out.contains("curve = 40:1700 60:3000 85:5300"), "{out}");
    }

    #[test]
    fn choosing_curve_keeps_a_hand_written_one() {
        let text = "fan = auto\ncurve = 40:1700 60:3000 85:5300\n";
        let mut d = draft(text);
        d.set_fan(FanChoice::Curve);
        let out = d.render_onto(text);
        assert!(out.contains("curve = 40:1700 60:3000 85:5300"), "{out}");
        assert!(matches!(Config::parse(&out).fan, FanMode::Curve(_)));
        // With no curve in the file, the one on screen is written.
        let mut d = draft("fan = auto\n");
        d.set_fan(FanChoice::Curve);
        assert!(matches!(
            Config::parse(&d.render_onto("fan = auto\n")).fan,
            FanMode::Curve(_)
        ));
    }

    #[test]
    fn sliders_out_of_order_are_warned_about() {
        let b = bounds();
        let mut d = draft("low-power = 50 60\nbalanced = 70 100\nperformance = 90 100\n");
        assert!(d.order_warnings().is_empty());
        d.set_pl1(2, 50.0, &b);
        let w = d.order_warnings();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].starts_with("Performance (50/100 W) is set below Balanced"),
            "{w:?}"
        );
        // A mode left to the firmware is not compared.
        assert!(draft("balanced = 70 100\n").order_warnings().is_empty());
    }

    #[test]
    fn curve_stays_rising_and_ends_at_full_speed() {
        let b = bounds();
        let mut d = draft("");
        d.set_point(1, 4000.0, &b);
        for w in d.curve.windows(2) {
            assert!(w[1] >= w[0], "{:?}", d.curve);
        }
        d.set_point(3, 1800.0, &b);
        for w in d.curve.windows(2) {
            assert!(w[1] >= w[0], "{:?}", d.curve);
        }
        assert_eq!(d.curve[4], 5300.0);
        d.set_point(4, 2000.0, &b);
        assert_eq!(d.curve[4], 5300.0, "the last point is pinned");
    }

    #[test]
    fn applying_keeps_what_changed_since_opening() {
        let mut d = draft("performance = 90 100\nfan = auto\n");
        d.set_pl1(2, 80.0, &bounds());
        // Meanwhile the charging policy was saved from the Battery card.
        let now = "performance = 90 100\nfan = auto\ncharge      = long-life\n";
        let cfg = Config::parse(&d.render_onto(now));
        assert_eq!(cfg.charge.as_deref(), Some("long-life"));
        assert_eq!(cfg.for_mode("performance").map(|l| l.pl1_w), Some(80.0));
    }

    #[test]
    fn rendered_text_parses_and_keeps_comments() {
        let mut d = draft("# keep me\nperformance = 90 100\n");
        d.set_pl2(2, 110.0, &bounds());
        d.set_fan(FanChoice::Curve);
        let out = d.render_onto(&d.base);
        assert!(out.contains("# keep me"));
        let cfg = Config::parse(&out);
        assert!(cfg.problems.is_empty(), "{:?}", cfg.problems);
        let perf = cfg.for_mode("performance").unwrap();
        assert_eq!((perf.pl1_w, perf.pl2_w), (90.0, 110.0));
        // The modes Fn+Q cannot reach follow Performance.
        assert_eq!(cfg.for_mode("max-power").map(|l| l.pl2_w), Some(110.0));
        assert_eq!(cfg.for_mode("custom").map(|l| l.pl2_w), Some(110.0));
        match &cfg.fan {
            FanMode::Curve(c) => assert!(c.check_against(5300).is_ok()),
            other => panic!("expected a curve, got {other:?}"),
        }
    }
}
