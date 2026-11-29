//! The Tune page: power limits per mode, and the fan mode and curve.
//!
//! Every range comes from the machine. The sliders cannot leave what the
//! firmware declares, burst cannot drop below sustained, and the fan curve's
//! last point is pinned to full speed — the same rules `legionc` enforces when
//! it installs the result, so the window never offers what will be refused.
//!
//! Edits are made on the text of the installed file, so its comments survive.

use crate::{style, Message};
use iced::widget::{button, column, container, row, slider, space, text};
use iced::{Alignment, Color, Element, Length};
use legion_config::{edit, Config, FanMode};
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
}

impl Bounds {
    pub fn read() -> Self {
        let b = PowerBounds::read(&FirmwareAttributes::read());
        let w = |x: &Option<legion_hal::bounds::Bound>, d: f64| x.as_ref().map_or(d, |b| b.watts);
        let fans = legion_hal::fans::fans();
        let fan_min = fans.iter().filter_map(|f| f.min).max().unwrap_or(1700) as f64;
        let fan_max = fans.iter().filter_map(|f| f.max).min().unwrap_or(5300) as f64;
        Self {
            pl1: (w(&b.pl1_min, 30.0), w(&b.pl1_max, 55.0)),
            pl2: (w(&b.pl2_min, 30.0), w(&b.pl2_max, 55.0)),
            fan: (fan_min, fan_max),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Draft {
    /// The installed file's text; edits are applied onto it.
    pub base: String,
    /// (sustained, burst) per entry of [`MODES`].
    pub limits: [(f64, f64); 3],
    pub fan: FanChoice,
    /// rpm per entry of [`CURVE_TEMPS`].
    pub curve: [f64; 5],
    pub dirty: bool,
}

impl Draft {
    pub fn load(bounds: &Bounds) -> Self {
        let base = std::fs::read_to_string(crate::data::config_path()).unwrap_or_default();
        let cfg = Config::parse(&base);
        let mut limits = [(bounds.pl1.0, bounds.pl2.0); 3];
        for (i, (mode, _, _)) in MODES.iter().enumerate() {
            if let Some(l) = cfg.for_mode(mode) {
                limits[i] = (l.pl1_w, l.pl2_w);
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
            base,
            limits,
            fan,
            curve,
            dirty: false,
        };
        d.curve[4] = bounds.fan.1;
        d
    }

    pub fn set_pl1(&mut self, i: usize, v: f64) {
        self.limits[i].0 = v.round();
        if self.limits[i].1 < self.limits[i].0 {
            self.limits[i].1 = self.limits[i].0;
        }
        self.dirty = true;
    }

    pub fn set_pl2(&mut self, i: usize, v: f64) {
        self.limits[i].1 = v.round();
        if self.limits[i].0 > self.limits[i].1 {
            self.limits[i].0 = self.limits[i].1;
        }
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
        self.dirty = true;
    }

    pub fn set_fan(&mut self, f: FanChoice) {
        self.fan = f;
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

    /// The configuration text with this draft's lines set on `base`; every
    /// other line is kept as it is.
    pub fn render_onto(&self, base: &str) -> String {
        let mut t = base.to_string();
        for (i, (mode, _, _)) in MODES.iter().enumerate() {
            let (a, b) = self.limits[i];
            t = edit::set(&t, mode, &format!("{a:.0} {b:.0}"));
        }
        let (a, b) = self.limits[2];
        for mirror in ["max-power", "custom"] {
            t = edit::set(&t, mirror, &format!("{a:.0} {b:.0}"));
        }
        let curve = CURVE_TEMPS
            .iter()
            .zip(self.curve.iter())
            .map(|(t, r)| format!("{t:.0}:{r:.0}"))
            .collect::<Vec<_>>()
            .join(" ");
        t = edit::set(&t, "curve", &curve);
        let word = match self.fan {
            FanChoice::Auto => "auto",
            FanChoice::Max => "max",
            FanChoice::Curve => "curve",
        };
        edit::set(&t, "fan", word)
    }
}

fn snap(v: f64, b: &Bounds) -> f64 {
    ((v / 100.0).round() * 100.0).clamp(b.fan.0, b.fan.1)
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
            watts_slider("Sustained (PL1)", b.pl1, pl1, move |v| Message::Pl1(i, v)),
            watts_slider("Burst (PL2)", b.pl2, pl2, move |v| Message::Pl2(i, v)),
        ]
        .spacing(14),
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

pub fn view<'a>(
    d: &'a Draft,
    b: &'a Bounds,
    status: &'a Option<(bool, String)>,
    applying: bool,
) -> Element<'a, Message> {
    let modes = row![mode_card(0, d, b), mode_card(1, d, b), mode_card(2, d, b)].spacing(14);

    let apply = button(
        text(if applying { "Applying…" } else { "Apply" })
            .size(14)
            .font(style::bold()),
    )
    .padding([10, 28])
    .style(style::primary);
    let apply = if d.dirty && !applying {
        apply.on_press(Message::Apply)
    } else {
        apply
    };
    let revert = button(text("Revert").size(14).font(style::semibold()))
        .padding([10, 22])
        .style(style::chip(false));
    let revert = if d.dirty && !applying {
        revert.on_press(Message::Revert)
    } else {
        revert
    };

    let status_line: Element<'a, Message> = match status {
        Some((true, s)) => text(s.clone()).size(13).color(style::GOOD).into(),
        Some((false, s)) => text(s.clone()).size(13).color(style::WARN).into(),
        None => text(
            "Ranges come from this machine's firmware. Higher limits mean more heat and fan noise — \
             try a value with `legionc test` first.",
        )
        .size(12)
        .color(style::FAINT)
        .into(),
    };

    column![
        modes,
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
        }
    }

    fn draft(text: &str) -> Draft {
        let b = bounds();
        let cfg = Config::parse(text);
        let mut d = Draft {
            base: text.to_string(),
            limits: [(50.0, 60.0); 3],
            fan: FanChoice::Auto,
            curve: default_curve(&b),
            dirty: false,
        };
        for (i, (mode, _, _)) in MODES.iter().enumerate() {
            if let Some(l) = cfg.for_mode(mode) {
                d.limits[i] = (l.pl1_w, l.pl2_w);
            }
        }
        d
    }

    #[test]
    fn burst_never_drops_below_sustained() {
        let mut d = draft("performance = 90 100\n");
        d.set_pl1(2, 120.0);
        assert_eq!(d.limits[2], (120.0, 120.0));
        d.set_pl2(2, 80.0);
        assert_eq!(d.limits[2], (80.0, 80.0));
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
        d.set_pl1(2, 80.0);
        // Meanwhile the charging policy was saved from the Battery card.
        let now = "performance = 90 100\nfan = auto\ncharge      = long-life\n";
        let cfg = Config::parse(&d.render_onto(now));
        assert_eq!(cfg.charge.as_deref(), Some("long-life"));
        assert_eq!(cfg.for_mode("performance").map(|l| l.pl1_w), Some(80.0));
    }

    #[test]
    fn rendered_text_parses_and_keeps_comments() {
        let mut d = draft("# keep me\nperformance = 90 100\n");
        d.set_pl2(2, 110.0);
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
