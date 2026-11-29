//! legion-center — the desktop window.
//!
//! One screen, read at a glance: the mode, what the CPU and GPU are doing
//! right now, what is holding them back, and the fans and battery. Every
//! configured value is shown next to the measured one, because the gap
//! between the two is the thing that is otherwise invisible.
//!
//! It runs as the ordinary user. Switching mode goes through
//! power-profiles-daemon, which allows that without a password; legiond then
//! applies the limits for the new mode, exactly as when Fn+Q is pressed.
//! Changing the charging policy, the limits or the fans needs root and goes
//! through pkexec, which `legionc` then checks against the firmware's bounds.

mod data;
mod style;
mod tune;

use data::{Gpu, Live, Machine};
use iced::widget::{button, column, container, progress_bar, row, scrollable, space, text};
use iced::{Alignment, Color, Element, Length, Subscription, Task};
use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Tune,
}

/// (platform profile name, label, power-profiles-daemon name, colour, hint)
const MODES: [(&str, &str, &str, Color, &str); 3] = [
    (
        "low-power",
        "Quiet",
        "power-saver",
        style::QUIET,
        "Cool and silent",
    ),
    (
        "balanced",
        "Balanced",
        "balanced",
        style::BALANCED,
        "Everyday work",
    ),
    (
        "performance",
        "Performance",
        "performance",
        style::PERFORMANCE,
        "Full power",
    ),
];

const STATS_H: f32 = 150.0;
const BOTTOM_H: f32 = 176.0;

/// (firmware name, label)
const CHARGE: [(&str, &str); 3] = [
    ("Fast", "Rapid"),
    ("Standard", "Standard"),
    ("Long_Life", "Conservation"),
];

struct App {
    machine: Machine,
    live: Live,
    ticks: u64,
    note: Option<String>,
    page: Page,
    bounds: tune::Bounds,
    draft: tune::Draft,
    /// Outcome of the last Apply: (succeeded, what to say).
    status: Option<(bool, String)>,
    /// Set while pkexec and legionc run; the answer arrives here.
    applying: Option<mpsc::Receiver<(bool, String)>>,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    SetMode(&'static str),
    SetCharge(&'static str),
    ShowPage(Page),
    Pl1(usize, f64),
    Pl2(usize, f64),
    Fan(tune::FanChoice),
    Point(usize, f64),
    Apply,
    Revert,
}

fn boot() -> App {
    let bounds = tune::Bounds::read();
    App {
        machine: Machine::read(),
        live: data::read_live(true, &Gpu::Absent),
        ticks: 0,
        note: None,
        // `legion-center --tune` opens straight on the Tune page.
        page: if std::env::args().any(|a| a == "--tune") {
            Page::Tune
        } else {
            Page::Overview
        },
        draft: tune::Draft::load(&bounds),
        bounds,
        status: None,
        applying: None,
    }
}

/// Installs a configuration through `pkexec legionc config import -`, in a
/// thread, so the window keeps drawing while the password dialog is open.
fn install_config(text: String) -> mpsc::Receiver<(bool, String)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let child = std::process::Command::new("pkexec")
            .args(["/usr/bin/legionc", "config", "import", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn();
        let result = match child {
            Err(e) => (false, format!("could not start pkexec: {e}")),
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                match child.wait_with_output() {
                    Err(e) => (false, format!("pkexec failed: {e}")),
                    Ok(out) => {
                        let said = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
                        match out.status.code() {
                            Some(0) => {
                                (true, "Applied — legiond picked up the new settings".into())
                            }
                            // pkexec: 126 dismissed, 127 not authorised.
                            Some(126) => {
                                (false, "Not applied: authentication was cancelled".into())
                            }
                            Some(127) => (false, "Not applied: not authorised".into()),
                            _ => {
                                let err = said(&out.stderr);
                                (false, format!("Not applied: {}", err.replace('\n', " ")))
                            }
                        }
                    }
                }
            }
        };
        let _ = tx.send(result);
    });
    rx
}

/// Starts a program without waiting for it; a thread reaps it when it ends.
fn spawn(program: &str, args: &[&str]) -> Result<(), String> {
    match std::process::Command::new(program).args(args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("could not start {program}: {e}")),
    }
}

fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::Tick => {
            app.ticks += 1;
            // nvidia-smi costs a process start; once every two seconds is enough.
            let ask_gpu = app.ticks % 2 == 0;
            app.live = data::read_live(ask_gpu, &app.live.gpu);
            if let Some(rx) = &app.applying {
                if let Ok((ok, said)) = rx.try_recv() {
                    app.applying = None;
                    if ok {
                        // Start again from what is now installed.
                        app.draft = tune::Draft::load(&app.bounds);
                        app.machine = Machine::read();
                    }
                    app.status = Some((ok, said));
                }
            }
        }
        Message::ShowPage(p) => app.page = p,
        Message::Pl1(i, v) => app.draft.set_pl1(i, v),
        Message::Pl2(i, v) => app.draft.set_pl2(i, v),
        Message::Fan(f) => app.draft.set_fan(f),
        Message::Point(i, v) => app.draft.set_point(i, v, &app.bounds),
        Message::Revert => {
            app.draft = tune::Draft::load(&app.bounds);
            app.status = None;
        }
        Message::Apply => {
            if app.applying.is_none() {
                app.status = None;
                app.applying = Some(install_config(app.draft.render_current()));
            }
        }
        Message::SetMode(ppd) => {
            app.note = spawn("powerprofilesctl", &["set", ppd]).err();
        }
        Message::SetCharge(kind) => {
            let arg = match kind {
                "Fast" => "fast",
                "Long_Life" => "long-life",
                _ => "standard",
            };
            app.note = spawn("pkexec", &["/usr/bin/legionc", "battery", "charge", arg]).err();
        }
    }
    Task::none()
}

// ------------------------------------------------------------------ pieces

fn label<'a>(s: &'a str) -> Element<'a, Message> {
    text(s)
        .size(11)
        .font(style::semibold())
        .color(style::MUTED)
        .into()
}

fn sub<'a>(s: String) -> Element<'a, Message> {
    text(s).size(13).color(style::MUTED).into()
}

fn big<'a>(s: String, colour: Color) -> Element<'a, Message> {
    text(s).size(36).font(style::bold()).color(colour).into()
}

fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(20)
        .width(Length::Fill)
        .style(style::card)
        .into()
}

/// A card of fixed height, so cards side by side line up whatever they hold.
fn card_h<'a>(height: f32, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(20)
        .width(Length::Fill)
        .height(height)
        .style(style::card)
        .into()
}

fn meter<'a>(value: f64, max: f64, colour: Color) -> Element<'a, Message> {
    progress_bar(0.0..=max.max(1.0) as f32, value.clamp(0.0, max) as f32)
        .girth(6)
        .style(style::meter(colour))
        .into()
}

fn watts(v: Option<f64>) -> String {
    v.map(|w| format!("{w:.0} W")).unwrap_or_else(|| "—".into())
}

// ------------------------------------------------------------------ view

fn header(app: &App) -> Element<'_, Message> {
    let (dot, status) = match (&app.live.measured, app.live.daemon_running) {
        (Some(_), _) => (style::GOOD, "legiond is running"),
        // Running but silent: just started, or an older version that does
        // not share measurements yet.
        (None, true) => (style::WARN, "legiond is running but not sharing live data"),
        (None, false) => (
            style::WARN,
            "legiond is not running — limits are not applied",
        ),
    };
    let tab = |p: Page, title: &'static str| {
        button(text(title).size(13).font(style::semibold()))
            .padding([6, 16])
            .style(style::chip(app.page == p))
            .on_press(Message::ShowPage(p))
    };
    row![
        column![
            text("LEGION CENTER")
                .size(13)
                .font(style::bold())
                .color(style::TEXT),
            text(format!("{}  ·  {}", app.machine.model, app.machine.cpu))
                .size(13)
                .color(style::MUTED),
        ]
        .spacing(4),
        space::horizontal(),
        row![tab(Page::Overview, "Overview"), tab(Page::Tune, "Tune")].spacing(8),
        space::horizontal(),
        row![
            text("●").size(12).color(dot),
            text(status).size(12).color(style::MUTED),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .align_y(Alignment::Center)
    .into()
}

fn modes(app: &App) -> Element<'_, Message> {
    let mut r = row![].spacing(14);
    for (name, title, ppd, colour, hint) in MODES {
        let active = app.live.mode == name;
        let limits = app
            .machine
            .config
            .as_ref()
            .and_then(|c| c.for_mode(name))
            .map(|l| format!("CPU {:.0} W sustained · {:.0} W burst", l.pl1_w, l.pl2_w))
            .unwrap_or_else(|| "firmware default".into());
        let tile = column![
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
                text(title).size(20).font(style::bold()),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            text(hint).size(13).color(style::MUTED),
            text(limits)
                .size(12)
                .color(if active { style::TEXT } else { style::FAINT }),
        ]
        .spacing(6);
        r = r.push(
            button(tile)
                .padding(18)
                .width(Length::Fill)
                .style(style::mode_tile(colour, active))
                .on_press(Message::SetMode(ppd)),
        );
    }
    column![
        r,
        text("Fn+Q on the keyboard switches the same modes.")
            .size(12)
            .color(style::FAINT)
    ]
    .spacing(8)
    .into()
}

fn stats(app: &App) -> Element<'_, Message> {
    let l = &app.live;
    let m = l.measured.as_ref();
    let trip = m
        .and_then(|m| m.thermal_trip_c)
        .map(f64::from)
        .unwrap_or(97.0);

    // CPU power: measured next to the limit that applies.
    let pkg = m.and_then(|m| m.package_w);
    let cpu_power = card_h(
        STATS_H,
        column![
            label("CPU POWER"),
            big(watts(pkg), style::TEXT),
            sub(format!(
                "limit {} sustained · {} burst",
                watts(l.pl1_w),
                watts(l.pl2_w)
            )),
            meter(pkg.unwrap_or(0.0), l.pl2_w.unwrap_or(1.0), style::TEXT),
        ]
        .spacing(8),
    );

    let clock = card_h(
        STATS_H,
        column![
            label("CPU CLOCK"),
            big(
                m.and_then(|m| m.avg_mhz)
                    .map(|v| format!("{:.1} GHz", v / 1000.0))
                    .unwrap_or_else(|| "—".into()),
                style::TEXT
            ),
            sub("average while busy".into()),
        ]
        .spacing(8),
    );

    let t = l.cpu_temp.unwrap_or(0.0);
    let temp = card_h(
        STATS_H,
        column![
            label("CPU TEMPERATURE"),
            big(
                l.cpu_temp
                    .map(|v| format!("{v:.0} °C"))
                    .unwrap_or_else(|| "—".into()),
                style::heat(t, trip)
            ),
            sub(format!("protection at {trip:.0} °C")),
            meter(t, trip, style::heat(t, trip)),
        ]
        .spacing(8),
    );

    let gpu = card_h(
        STATS_H,
        match &l.gpu {
            Gpu::Awake(g) => column![
                label("GPU"),
                big(
                    format!(
                        "{} · {}",
                        watts(g.power_w),
                        g.temp_c
                            .map(|v| format!("{v:.0} °C"))
                            .unwrap_or_else(|| "—".into())
                    ),
                    style::TEXT
                ),
                sub(format!(
                    "limit {} of {}{}",
                    watts(g.limit_w),
                    watts(g.max_limit_w),
                    if g.looks_stuck_low() {
                        " — stuck low!"
                    } else {
                        ""
                    }
                )),
            ]
            .spacing(8),
            Gpu::Asleep => column![
                label("GPU"),
                big("Asleep".into(), style::FAINT),
                sub("not woken just to be looked at".into()),
            ]
            .spacing(8),
            Gpu::Unknown => column![
                label("GPU"),
                big("—".into(), style::FAINT),
                sub("awake, but did not answer".into()),
            ]
            .spacing(8),
            Gpu::Absent => column![label("GPU"), big("None".into(), style::FAINT)].spacing(8),
        },
    );

    row![cpu_power, clock, temp, gpu].spacing(14).into()
}

fn insight(app: &App) -> Element<'_, Message> {
    let (colour, line) = match &app.live.measured {
        Some(m) => {
            let thermal = m.limited_by.contains("thermal") || m.limited_by.contains("PROCHOT");
            (
                if thermal { style::WARN } else { style::TEXT },
                data::explain_limit(&m.limited_by, m.package_w, app.live.pl1_w),
            )
        }
        None => (
            style::MUTED,
            "Start legiond to see what is holding the CPU back".to_string(),
        ),
    };
    card(
        row![
            label("RIGHT NOW"),
            text(line).size(16).font(style::semibold()).color(colour),
        ]
        .spacing(16)
        .align_y(Alignment::Center),
    )
}

fn fans(app: &App) -> Element<'_, Message> {
    let l = &app.live;
    let rpm: Vec<String> = l
        .fans
        .iter()
        .map(|(r, _)| r.map(|v| v.to_string()).unwrap_or_else(|| "—".into()))
        .collect();
    let fixed = l.fans.iter().any(|(_, t)| matches!(t, Some(t) if *t > 0));
    let mode = match l.measured.as_ref().map(|m| m.fan.as_str()) {
        Some("curve") => "following legion-center's curve",
        Some("max") => "held at maximum",
        _ if fixed => "fixed speed",
        _ => "firmware decides",
    };
    let top = l.fans.iter().filter_map(|(r, _)| *r).max().unwrap_or(0) as f64;
    card_h(
        BOTTOM_H,
        column![
            label("FANS"),
            big(format!("{} rpm", rpm.join(" · ")), style::TEXT),
            sub(mode.into()),
            meter(top, l.fan_max.unwrap_or(1) as f64, style::TEXT),
        ]
        .spacing(8),
    )
}

fn battery(app: &App) -> Element<'_, Message> {
    let Some(b) = &app.live.battery else {
        return card_h(
            BOTTOM_H,
            column![label("BATTERY"), big("None".into(), style::FAINT)].spacing(8),
        );
    };
    let mut chips = row![].spacing(8);
    for (kind, title) in CHARGE {
        if !b.charge_types.iter().any(|c| c == kind) {
            continue;
        }
        let active = b.charge_type.as_deref() == Some(kind);
        chips = chips.push(
            button(text(title).size(13).font(style::semibold()))
                .padding([6, 14])
                .style(style::chip(active))
                .on_press(Message::SetCharge(kind)),
        );
    }
    card_h(
        BOTTOM_H,
        column![
            label("BATTERY"),
            big(
                format!(
                    "{} %",
                    b.percent
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "—".into())
                ),
                style::TEXT
            ),
            sub(format!(
                "{}  ·  health {}  ·  {} cycles",
                b.status.as_deref().unwrap_or("—"),
                b.health_percent()
                    .map(|h| format!("{h:.0} %"))
                    .unwrap_or_else(|| "—".into()),
                b.cycles
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "—".into())
            )),
            chips,
        ]
        .spacing(8),
    )
}

fn view(app: &App) -> Element<'_, Message> {
    let body: Element<'_, Message> = match app.page {
        Page::Overview => column![
            modes(app),
            stats(app),
            insight(app),
            row![fans(app), battery(app)].spacing(14),
        ]
        .spacing(18)
        .into(),
        Page::Tune => tune::view(&app.draft, &app.bounds, &app.status, app.applying.is_some()),
    };
    let mut page = column![header(app), body].spacing(18).padding(28);
    if let Some(n) = &app.note {
        page = page.push(text(n.clone()).size(12).color(style::WARN));
    }
    page = page.push(
        text("Independent project, not affiliated with Lenovo.")
            .size(11)
            .color(style::FAINT),
    );
    container(scrollable(page))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(style::BG.into()),
            ..Default::default()
        })
        .into()
}

fn subscription(_: &App) -> Subscription<Message> {
    iced::time::every(Duration::from_secs(1)).map(|_| Message::Tick)
}

/// Icon for X11 (`_NET_WM_ICON`), generated from packaging/legion-center.svg:
/// `rsvg-convert -w 64 -h 64 legion-center.svg | magick - -depth 8 rgba:icon-64.rgba`.
/// Wayland compositors take the icon from the desktop file instead, found by
/// the application id, which therefore matches `legion-center.desktop`.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");

fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        size: iced::Size::new(1100.0, 720.0),
        icon: iced::window::icon::from_rgba(ICON_RGBA.to_vec(), 64, 64).ok(),
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "legion-center".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn main() -> iced::Result {
    iced::application(boot, update, view)
        .title("Legion Center")
        .theme(|_: &App| style::theme())
        .subscription(subscription)
        .default_font(style::font())
        .window(window_settings())
        .run()
}
