//! legionc — command line front end.
//!
//! `report` prints what the machine is configured to do; `watch` prints what
//! it actually does, which is not the same thing and is the whole reason this
//! tool exists. The writing commands need root.

use legion_hal::{cpu, msr, rapl, Machine};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Longest a fan or load test may run. Long enough to reach a steady state,
/// short enough that a forgotten terminal does not hold the machine.
const MAX_TEST_SECS: u64 = 600;

/// Set by Ctrl+C, a closed terminal or SIGTERM while a test runs, so the test
/// ends through its normal path and puts the fans or limits back.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Without this, the default action of these signals kills the process on
/// the spot and nothing is restored — a fixed fan speed would stay behind.
fn catch_signals() {
    let h = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // Safety: the handler only stores to an atomic, which is signal safe.
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            libc::signal(sig, h);
        }
    }
}

/// Sleeps up to `d`, waking early if a test was interrupted. Returns whether
/// to carry on.
fn nap(d: Duration) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if STOP.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !STOP.load(Ordering::SeqCst)
}

/// Through pkexec the window may do exactly two things: install a
/// configuration from stdin, and set the charging policy. The polkit
/// permission is kept for a few minutes after a password, so anything wider
/// would hand every process in the session a root `fan test`, `set` or a
/// root read of any file through `config check PATH`. Everything else needs
/// sudo.
fn allowed_through_pkexec(args: &[String]) -> bool {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    matches!(
        a.as_slice(),
        ["config", "import", "-"] | ["battery", "charge", "fast" | "standard" | "long-life"]
    )
}

fn main() {
    // pkexec passes the caller's umask on; a permissive one would make the
    // root configuration writable by everyone.
    // Safety: umask cannot fail.
    unsafe {
        libc::umask(0o022);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if std::env::var_os("PKEXEC_UID").is_some() && !allowed_through_pkexec(&args) {
        eprintln!(
            "through pkexec only `config import -` and `battery charge` are allowed; \
             use sudo for the rest"
        );
        std::process::exit(126);
    }
    let cmd = args.first().map(String::as_str).unwrap_or("report");
    match cmd {
        "report" => report(),
        "watch" => {
            let secs = args
                .get(1)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(10);
            watch(secs);
        }
        "bounds" => bounds_cmd(),
        "set" => apply_cmd(&args, false),
        "test" => apply_cmd(&args, true),
        "fan" | "fans" => fan_cmd(&args),
        "battery" | "bat" => battery_cmd(&args),
        "config" => config_cmd(&args),
        "-h" | "--help" | "help" => usage(),
        other => {
            eprintln!("unknown command: {other}\n");
            usage();
            std::process::exit(2);
        }
    }
}

fn usage() {
    println!("legionc — read the power and thermal state of a Lenovo Legion laptop");
    println!();
    println!("  legionc report        what the machine is configured to do");
    println!("  legionc watch [secs]  what it actually does, sampled once a second");
    println!("  legionc bounds        the limits this machine declares as safe");
    println!("  legionc test  --pl1 W --pl2 W [-s secs]   apply, measure, restore");
    println!("  legionc set   --pl1 W --pl2 W [--verify]  apply and keep");
    println!("  legionc fan                 show fans");
    println!("  legionc fan auto | max      hand fans to firmware / run them flat out");
    println!("  legionc fan test RPM [-s secs]   fixed speed under a temperature guard");
    println!("  legionc battery                          charge, health, policy");
    println!("  legionc battery charge fast|standard|long-life");
    println!("  legionc battery usb on|off               power USB while off or asleep");
    println!("  legionc config [show]                    the installed configuration");
    println!("  legionc config check FILE|-              validate without installing");
    println!("  legionc config import FILE|-             validate, install, reload legiond");
    println!();
    println!("A fixed fan speed is NOT overridden by firmware, so `fan test` always");
    println!("returns to auto and drops out at 90 C. For a lasting curve use legiond.");
    println!();
    println!("`test` always puts the old values back, also on Ctrl+C. `set` keeps them");
    println!("until reboot. Tests run at most {MAX_TEST_SECS} s.");
    println!("Writing and measuring need root. Add --battery to allow it off mains.");
}

fn w(uw: Option<u64>) -> String {
    match uw {
        Some(v) => format!("{:.0} W", v as f64 / 1e6),
        None => "-".into(),
    }
}

fn report() {
    let m = Machine::probe();

    println!("MACHINE");
    println!(
        "  vendor         {}",
        m.dmi.vendor.as_deref().unwrap_or("-")
    );
    println!(
        "  model          {} ({})",
        m.dmi.product_version.as_deref().unwrap_or("-"),
        m.dmi.product_name.as_deref().unwrap_or("-")
    );
    println!(
        "  bios           {}",
        m.dmi.bios_version.as_deref().unwrap_or("-")
    );
    println!("  cpu            {}", m.cpu_model.as_deref().unwrap_or("-"));
    println!("  logical cpus   {}", m.cpus.len());
    if !m.is_supported_vendor() {
        println!("  note           not a Lenovo machine with WMI attributes; output will be thin");
    }

    println!();
    println!("POWER LIMITS");
    let binding = m.binding_zone().map(|z| z.id.clone());
    for z in &m.rapl_zones {
        if !z.is_package() {
            continue;
        }
        let enabled = match z.enabled {
            Some(true) => "enabled",
            Some(false) => "disabled",
            None => "unknown",
        };
        let mark = if Some(&z.id) == binding.as_ref() {
            "<= enforced"
        } else {
            ""
        };
        println!("  {:<20} {:<9} {}", z.id, enabled, mark);
        for c in &z.constraints {
            println!(
                "      {:<12} {:>8}   window {:<12} ceiling {}",
                c.name.as_deref().unwrap_or("?"),
                w(c.power_limit_uw),
                c.time_window_us
                    .map(|v| format!("{v} us"))
                    .unwrap_or_else(|| "-".into()),
                w(c.max_power_uw),
            );
        }
    }
    if binding.is_none() {
        println!("  no enabled package zone found");
    }

    println!();
    println!("VENDOR KNOBS (apply in the 'custom' profile only)");
    if m.firmware.attributes.is_empty() {
        println!("  none — lenovo-wmi-other is not bound");
    }
    for a in &m.firmware.attributes {
        let range = match (a.min, a.max) {
            (Some(lo), Some(hi)) if hi > lo => format!("{lo}..{hi}"),
            _ => "fixed".into(),
        };
        println!(
            "  {:<18} now {:<6} default {:<6} range {:<10} {}",
            a.name,
            a.current
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            a.default
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            range,
            a.display_name.as_deref().unwrap_or("")
        );
    }

    println!();
    println!("PROFILE AND SCALING");
    println!(
        "  active         {}",
        m.profiles.active.as_deref().unwrap_or("-")
    );
    println!("  choices        {}", m.profiles.choices.join(" "));
    match m.profiles.custom_path() {
        Some(p) => println!("  custom via     {}", p.display()),
        None => println!("  custom         not selectable through the platform-profile class"),
    }
    println!(
        "  driver         {}   governor {}   epp {}",
        m.scaling.driver.as_deref().unwrap_or("-"),
        m.scaling.governor.as_deref().unwrap_or("-"),
        m.scaling.epp.as_deref().unwrap_or("-")
    );

    println!();
    println!("THERMAL");
    println!(
        "  package        {}",
        m.package_temp_c
            .map(|t| format!("{t:.0} C"))
            .unwrap_or_else(|| "-".into())
    );
    let fans: Vec<String> = m.fans.iter().map(|f| format!("{} rpm", f.rpm)).collect();
    println!(
        "  fans           {}",
        if fans.is_empty() {
            "-".into()
        } else {
            fans.join(" / ")
        }
    );
    for f in legion_hal::fans::fans() {
        println!(
            "  fan{} control   {}   range {}..{} rpm, step {}",
            f.index,
            match f.target {
                Some(0) => "firmware auto".to_string(),
                Some(t) => format!("FIXED at {t} rpm"),
                None => "-".to_string(),
            },
            opt(f.min),
            opt(f.max),
            opt(f.div)
        );
    }

    print_gpu();
    print_battery();

    match msr::Msr::open(&m.cpus) {
        Ok(msr) => print_msr(&msr),
        Err(e) => {
            println!();
            println!("SILICON (needs root)");
            println!("  {e}");
            println!("  run as root for the thermal trip point, the MSR lock bit");
            println!("  and the register that names the current limiting cause");
        }
    }
}

fn print_msr(msr: &msr::Msr) {
    println!();
    println!("SILICON");
    if let Ok(c) = msr::PlatformCapabilities::read(msr) {
        println!(
            "  base / min     {:.0} MHz / {:.0} MHz",
            c.base_mhz, c.min_mhz
        );
        println!(
            "  programmable   ratio {}   tdp {}   temperature {}",
            yes(c.programmable_ratio),
            yes(c.programmable_tdp),
            yes(c.programmable_temperature)
        );
    }
    if let Ok(t) = msr::ThermalTarget::read(msr) {
        println!(
            "  thermal trip   {} C  (Tjmax {} - offset {})",
            t.trip_c(),
            t.tjmax_c,
            t.offset_c
        );
    }
    if let Ok(p) = msr::PkgPowerLimit::read(msr) {
        println!(
            "  msr limits     PL1 {:.0} W ({})   PL2 {:.0} W ({})",
            p.pl1_w,
            enabled(p.pl1_enabled),
            p.pl2_w,
            enabled(p.pl2_enabled)
        );
        println!(
            "  msr lock bit   {}{}",
            yes(p.locked),
            if p.locked {
                "  — firmware locked these; the OS cannot change them"
            } else {
                ""
            }
        );
    }
    if let Ok(v) = msr.read_any(msr::reg::CORE_PERF_LIMIT_REASONS) {
        let r = msr::limit_reasons(v);
        println!(
            "  limited now    {}",
            if r.now.is_empty() {
                "nothing".into()
            } else {
                r.now.join(", ")
            }
        );
        println!(
            "  seen since boot {}",
            if r.logged.is_empty() {
                "nothing".into()
            } else {
                r.logged.join(", ")
            }
        );
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn enabled(b: bool) -> &'static str {
    if b {
        "enabled"
    } else {
        "disabled"
    }
}

fn watch(secs: u64) {
    let cpus = cpu::online_cpus();
    let msr = match msr::Msr::open(&cpus) {
        Ok(m) => Some(m),
        Err(e) => {
            eprintln!("note: no MSR access ({e}); frequency and cause will be missing");
            None
        }
    };
    let mut energy = match rapl::EnergyProbe::new() {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("note: no energy counter ({e}); run as root for watts");
            None
        }
    };
    let mut freq = msr.as_ref().and_then(|m| msr::FrequencyProbe::new(m).ok());

    println!(
        "{:>5}  {:>7}  {:>8}  {:>6}  {:>12}  {:>12}  limited by",
        "s", "watts", "avg MHz", "temp", "fans", "gpu"
    );
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(200));
    while start.elapsed().as_secs() < secs {
        std::thread::sleep(Duration::from_secs(1));
        let watts = energy.as_mut().and_then(|p| p.sample().ok());
        let mhz = match (freq.as_mut(), msr.as_ref()) {
            (Some(f), Some(m)) => f.sample(m).ok(),
            _ => None,
        };
        let temp = legion_hal::thermal::package_temp_c();
        let fans: Vec<String> = legion_hal::thermal::fans()
            .iter()
            .map(|f| f.rpm.to_string())
            .collect();
        let cause = msr
            .as_ref()
            .and_then(|m| m.read_any(msr::reg::CORE_PERF_LIMIT_REASONS).ok())
            .map(|v| {
                let r = msr::limit_reasons(v);
                if r.now.is_empty() {
                    "-".to_string()
                } else {
                    r.now.join(", ")
                }
            })
            .unwrap_or_else(|| "-".into());
        let gpu = gpu_cell();

        println!(
            "{:>5.0}  {:>7}  {:>8}  {:>6}  {:>12}  {:>12}  {}",
            start.elapsed().as_secs_f64(),
            watts
                .map(|v| format!("{v:.1}"))
                .unwrap_or_else(|| "-".into()),
            mhz.map(|v| format!("{v:.0}")).unwrap_or_else(|| "-".into()),
            temp.map(|v| format!("{v:.0} C"))
                .unwrap_or_else(|| "-".into()),
            if fans.is_empty() {
                "-".into()
            } else {
                fans.join("/")
            },
            gpu,
            cause
        );
        let _ = std::io::stdout().flush();
    }
}

fn opt(v: Option<u64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "?".into())
}

// ---------------------------------------------------------------------- gpu

/// "45 W 62 C", "asleep", or "-" — never wakes the GPU to fill the cell.
fn gpu_cell() -> String {
    match legion_hal::gpu::runtime_status().as_deref() {
        None => "-".into(),
        Some("active") => match legion_hal::gpu::status() {
            Some(s) => format!(
                "{} W {} C",
                s.power_w
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_else(|| "?".into()),
                s.temp_c
                    .map(|v| format!("{v:.0}"))
                    .unwrap_or_else(|| "?".into())
            ),
            None => "?".into(),
        },
        Some(_) => "asleep".into(),
    }
}

// ------------------------------------------------------------------- battery

fn charge_label(t: &str) -> &'static str {
    match t {
        "Fast" => "rapid charge",
        "Standard" => "standard",
        "Long_Life" => "conservation (stops short of full to slow wear)",
        _ => "unknown",
    }
}

/// The configuration's word for a charging policy.
fn charge_word(t: &str) -> &str {
    match t {
        "Fast" => "fast",
        "Standard" => "standard",
        "Long_Life" => "long-life",
        other => other,
    }
}

fn print_battery() {
    let Some(b) = legion_hal::battery::battery() else {
        return;
    };
    let f = |v: Option<f64>, unit: &str| {
        v.map(|x| format!("{x:.1} {unit}"))
            .unwrap_or_else(|| "-".into())
    };
    println!();
    println!("BATTERY");
    println!(
        "  charge         {}   {}",
        b.percent
            .map(|p| format!("{p} %"))
            .unwrap_or_else(|| "-".into()),
        b.status.as_deref().unwrap_or("-")
    );
    println!(
        "  energy         {} of {} (design {})",
        f(b.energy_now_wh, "Wh"),
        f(b.energy_full_wh, "Wh"),
        f(b.energy_design_wh, "Wh")
    );
    println!(
        "  health         {}   cycles {}",
        b.health_percent()
            .map(|h| format!("{h:.1} %"))
            .unwrap_or_else(|| "-".into()),
        opt(b.cycles)
    );
    println!("  power          {}", f(b.power_w, "W"));
    if let Some(t) = &b.charge_type {
        println!("  policy         {t} — {}", charge_label(t));
        println!("  offered        {}", b.charge_types.join(", "));
    }
    if let Some(u) = b.usb_charging {
        println!("  usb when off   {}", if u { "powered" } else { "off" });
    }
}

fn battery_cmd(args: &[String]) {
    match args.get(1).map(String::as_str) {
        None | Some("show") => {
            if legion_hal::battery::battery().is_none() {
                println!("no battery");
            }
            print_battery();
        }
        Some("charge") => {
            let Some(choice) = args.get(2) else {
                eprintln!("usage: legionc battery charge fast|standard|long-life");
                std::process::exit(2);
            };
            let t = match legion_apply::battery::set_charge_type(choice) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            };
            println!("charging policy: {t} — {}", charge_label(&t));
            // legiond applies the configured policy at every start, so a choice
            // made here but not written there would be undone at the next boot.
            let path = legion_config::DEFAULT_PATH;
            // A file that exists but cannot be read must not be replaced by
            // a single `charge` line: that would throw the limits away.
            let text = match std::fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => {
                    eprintln!("set, but not saved: cannot read {path}: {e}");
                    std::process::exit(1);
                }
            };
            let updated = legion_config::edit::set(&text, "charge", charge_word(&t));
            if updated != text {
                if let Err(e) = install_text(path, &updated) {
                    eprintln!("set, but not saved in {path}: {e}; it may revert at the next boot");
                    std::process::exit(1);
                }
                println!("saved in {path}");
                // The policy is already in force; legiond only needs to know
                // so that its own copy matches.
                let _ = reload_daemon();
            }
        }
        Some("usb") => {
            let on = match args.get(2).map(String::as_str) {
                Some("on") => true,
                Some("off") => false,
                _ => {
                    eprintln!("usage: legionc battery usb on|off");
                    std::process::exit(2);
                }
            };
            match legion_apply::battery::set_usb_charging(on) {
                Ok(()) => println!("usb power while off: {}", if on { "on" } else { "off" }),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Some(other) => {
            eprintln!("unknown battery command {other}: use show, charge or usb");
            std::process::exit(2);
        }
    }
}

fn print_gpu() {
    let Some(state) = legion_hal::gpu::runtime_status() else {
        return;
    };
    println!();
    println!("GPU");
    if state != "active" {
        println!("  state          {state} — not queried, so as not to wake it");
        return;
    }
    let Some(s) = legion_hal::gpu::status() else {
        println!("  state          awake, but nvidia-smi gave no answer");
        return;
    };
    let w = |v: Option<f64>| v.map(|x| format!("{x:.0} W")).unwrap_or_else(|| "-".into());
    println!("  model          {}", s.name.as_deref().unwrap_or("-"));
    println!(
        "  state          awake, {}",
        s.pstate.as_deref().unwrap_or("-")
    );
    println!(
        "  power          {} now, limit {} (ceiling {})",
        s.power_w
            .map(|x| format!("{x:.1} W"))
            .unwrap_or_else(|| "-".into()),
        w(s.limit_w),
        w(s.max_limit_w)
    );
    println!(
        "  temperature    {}",
        s.temp_c
            .map(|x| format!("{x:.0} C"))
            .unwrap_or_else(|| "-".into())
    );
    println!(
        "  clock / load   {} / {}",
        s.clock_mhz
            .map(|x| format!("{x:.0} MHz"))
            .unwrap_or_else(|| "-".into()),
        s.util_pct
            .map(|x| format!("{x:.0} %"))
            .unwrap_or_else(|| "-".into())
    );
    println!(
        "  limited by     {}",
        if s.reasons.is_empty() {
            "nothing".to_string()
        } else {
            s.reasons.join(", ")
        }
    );
    if s.looks_stuck_low() {
        println!(
            "  WARNING        the enforced limit is under half the ceiling; this is the\n\
             \x20                known Gen 10 fault where the GPU stays pinned low"
        );
    }
}

// ---------------------------------------------------------------------- fans

fn legiond_runs_curve() -> bool {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            std::fs::read_to_string(e.path().join("comm"))
                .map(|c| c.trim() == "legiond")
                .unwrap_or(false)
        })
}

fn fan_cmd(args: &[String]) {
    let sub = args.get(1).map(String::as_str).unwrap_or("show");
    if sub != "show" && legiond_runs_curve() {
        println!(
            "note: legiond is running and owns the fans if its config sets one;\n\
             \x20     a change here may be undone on its next tick"
        );
    }
    match sub {
        "show" => {
            for f in legion_hal::fans::fans() {
                println!(
                    "fan{}  {} rpm   {}   range {}..{} step {}",
                    f.index,
                    opt(f.rpm),
                    match f.target {
                        Some(0) => "firmware auto".to_string(),
                        Some(t) => format!("FIXED at {t}"),
                        None => "-".into(),
                    },
                    opt(f.min),
                    opt(f.max),
                    opt(f.div)
                );
            }
        }
        "auto" => report_result(
            legion_apply::fans::all_auto(),
            "fans returned to firmware auto",
        ),
        "max" => report_result(
            legion_apply::fans::all_max(),
            "fans at maximum until `legionc fan auto` (always safe for temperature)",
        ),
        "test" => fan_test(args),
        other => {
            eprintln!("unknown fan command {other}: use show, auto, max or test");
            std::process::exit(2);
        }
    }
}

fn report_result(r: Result<(), legion_apply::ApplyError>, ok: &str) {
    match r {
        Ok(()) => println!("{ok}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// Returns the fans to auto when dropped, however the test ends.
struct FanAutoGuard;

impl Drop for FanAutoGuard {
    fn drop(&mut self) {
        match legion_apply::fans::all_auto() {
            Ok(()) => println!("fans returned to firmware auto"),
            Err(e) => eprintln!("WARNING: could not return fans to auto: {e}"),
        }
    }
}

fn fan_test(args: &[String]) {
    const GUARD_C: f64 = 90.0;
    let Some(rpm) = args.get(2).and_then(|s| s.parse::<u64>().ok()) else {
        eprintln!("usage: legionc fan test RPM [-s secs]");
        std::process::exit(2);
    };
    let secs = args
        .iter()
        .position(|a| a == "-s" || a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(20)
        .min(MAX_TEST_SECS);

    catch_signals();
    let written = match legion_apply::fans::all_fixed(rpm) {
        Ok(w) => w,
        Err(e) => {
            // One fan may already be fixed when the next one fails.
            let _ = legion_apply::fans::all_auto();
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let _guard = FanAutoGuard;
    for (i, v) in &written {
        println!("fan{i} fixed at {v} rpm for {secs}s (drops out at {GUARD_C:.0} C)");
    }
    let start = Instant::now();
    while start.elapsed().as_secs() < secs {
        if !nap(Duration::from_secs(2)) {
            println!("interrupted, ending the test");
            break;
        }
        let t = legion_hal::thermal::package_temp_c();
        let rpm: Vec<String> = legion_hal::fans::fans()
            .iter()
            .map(|f| opt(f.rpm))
            .collect();
        println!(
            "{:>4.0}s  cpu {}  fans {}",
            start.elapsed().as_secs_f64(),
            t.map(|v| format!("{v:.0} C")).unwrap_or_else(|| "?".into()),
            rpm.join("/")
        );
        if t.is_none_or_hot(GUARD_C) {
            println!("temperature guard tripped, ending the test early");
            break;
        }
    }
}

trait Hot {
    fn is_none_or_hot(&self, limit: f64) -> bool;
}

impl Hot for Option<f64> {
    fn is_none_or_hot(&self, limit: f64) -> bool {
        !matches!(self, Some(t) if *t < limit)
    }
}

// ---------------------------------------------------------------- apply/test

struct Args {
    pl1: Option<f64>,
    pl2: Option<f64>,
    seconds: u64,
    allow_battery: bool,
    verify: bool,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        pl1: None,
        pl2: None,
        seconds: 30,
        allow_battery: false,
        verify: false,
    };
    let mut it = args.iter().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("{flag} needs a value"))
                .and_then(|v| v.parse::<f64>().map_err(|e| format!("{flag}: {e}")))
        };
        match flag.as_str() {
            "--pl1" | "--pl2" => {
                let w = value()?;
                if !(w.is_finite() && w > 0.0) {
                    return Err(format!("{flag}: {w} is not a number of watts"));
                }
                if flag == "--pl1" {
                    a.pl1 = Some(w);
                } else {
                    a.pl2 = Some(w);
                }
            }
            "--seconds" | "-s" => {
                let v = value()?;
                if !(v.is_finite() && v >= 1.0) {
                    return Err(format!("{flag}: {v} is not a number of seconds"));
                }
                a.seconds = (v as u64).min(MAX_TEST_SECS);
            }
            "--battery" => a.allow_battery = true,
            "--verify" => a.verify = true,
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(a)
}

fn show_bounds(bounds: &legion_hal::bounds::PowerBounds) {
    let line = |label: &str, b: &Option<legion_hal::bounds::Bound>| match b {
        Some(b) => println!("  {label:<10} {:>6.0} W   from {}", b.watts, b.source),
        None => println!("  {label:<10}      ?   not declared by this machine"),
    };
    println!("DECLARED BOUNDS");
    line("PL1 min", &bounds.pl1_min);
    line("PL1 max", &bounds.pl1_max);
    line("PL2 min", &bounds.pl2_min);
    line("PL2 max", &bounds.pl2_max);
}

fn bounds_cmd() {
    let fw = legion_hal::firmware::FirmwareAttributes::read();
    show_bounds(&legion_hal::bounds::PowerBounds::read(&fw));
}

/// Restores limits when it goes out of scope, including on an early return.
struct RestoreGuard<'a> {
    applier: &'a legion_apply::Applier,
    before: legion_apply::Limits,
    armed: bool,
}

impl Drop for RestoreGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        match self.applier.restore(&self.before) {
            Ok(after) => println!("restored: {after}"),
            Err(e) => eprintln!("WARNING: could not restore limits: {e}\nreboot clears them"),
        }
    }
}

fn apply_cmd(args: &[String], revert: bool) {
    let a = match parse_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if a.pl1.is_none() && a.pl2.is_none() {
        eprintln!("nothing to do: pass --pl1 and/or --pl2 in watts");
        std::process::exit(2);
    }
    if revert || a.verify {
        catch_signals();
    }

    let applier = match legion_apply::Applier::new() {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let fw = legion_hal::firmware::FirmwareAttributes::read();
    let bounds = legion_hal::bounds::PowerBounds::read(&fw);

    let before = applier.read();
    println!("zone     {}", applier.zone_id());
    println!("before   {before}");

    let plan = applier.plan(
        legion_apply::Request {
            pl1_w: a.pl1,
            pl2_w: a.pl2,
        },
        &bounds,
    );
    for note in &plan.notes {
        println!("note     {note}");
    }

    let after = match applier.apply(&plan, a.allow_battery) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("after    {after}");
    if legion_apply::accepted(&plan, &after) {
        println!("result   firmware accepted the values");
    } else {
        println!("result   firmware did NOT take the values; it is overriding them");
    }

    let mut guard = RestoreGuard {
        applier: &applier,
        before,
        armed: revert,
    };

    if a.verify || revert {
        println!();
        verify_cmd(a.seconds);
    }
    guard.armed = revert;
}

fn verify_cmd(seconds: u64) {
    let cfg = legion_verify::Config {
        seconds,
        cancel: Some(&STOP),
        ..Default::default()
    };
    println!(
        "loading {} threads with {} for {}s",
        cfg.threads,
        legion_verify::load::kind(),
        cfg.seconds
    );
    println!(
        "{:>5}  {:>7}  {:>8}  {:>6}  {:>12}  limited by",
        "s", "watts", "avg MHz", "temp", "fans"
    );
    let report = match legion_verify::run(&cfg) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("measurement failed: {e} (run as root)");
            return;
        }
    };
    for s in &report.samples {
        println!(
            "{:>5.0}  {:>7.1}  {:>8}  {:>6}  {:>12}  {}",
            s.at_s,
            s.watts,
            s.mhz
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "-".into()),
            s.temp_c
                .map(|v| format!("{v:.0} C"))
                .unwrap_or_else(|| "-".into()),
            if s.fans.is_empty() {
                "-".to_string()
            } else {
                s.fans
                    .iter()
                    .map(|f| f.to_string())
                    .collect::<Vec<_>>()
                    .join("/")
            },
            if s.causes.is_empty() {
                "-".to_string()
            } else {
                s.causes.join(", ")
            }
        );
    }
    println!();
    println!(
        "steady   {:.1} W   {}   peak {:.1} W   hottest {}",
        report.steady_watts,
        report
            .steady_mhz
            .map(|v| format!("{v:.0} MHz"))
            .unwrap_or_else(|| "-".into()),
        report.peak_watts,
        report
            .max_temp_c
            .map(|v| format!("{v:.0} C"))
            .unwrap_or_else(|| "-".into())
    );
    println!("verdict  {}", report.verdict());
}

// -------------------------------------------------------------------- config

/// Everything that makes a configuration unsafe or meaningless here. Limits
/// are checked against what this machine declares, never against constants.
fn validate(cfg: &legion_config::Config) -> Vec<String> {
    let mut errors: Vec<String> = cfg.problems.clone();
    let fw = legion_hal::firmware::FirmwareAttributes::read();
    let b = legion_hal::bounds::PowerBounds::read(&fw);
    let within = in_range;
    for (mode, l) in &cfg.modes {
        if !within(l.pl1_w, &b.pl1_min, &b.pl1_max) {
            errors.push(format!(
                "{mode}: PL1 {:.0} W is outside {}..{} W declared by this machine",
                l.pl1_w,
                b.pl1_min
                    .as_ref()
                    .map_or("?".into(), |x| format!("{:.0}", x.watts)),
                b.pl1_max
                    .as_ref()
                    .map_or("?".into(), |x| format!("{:.0}", x.watts))
            ));
        }
        if !within(l.pl2_w, &b.pl2_min, &b.pl2_max) {
            errors.push(format!(
                "{mode}: PL2 {:.0} W is outside {}..{} W declared by this machine",
                l.pl2_w,
                b.pl2_min
                    .as_ref()
                    .map_or("?".into(), |x| format!("{:.0}", x.watts)),
                b.pl2_max
                    .as_ref()
                    .map_or("?".into(), |x| format!("{:.0}", x.watts))
            ));
        }
        if l.pl2_w < l.pl1_w {
            errors.push(format!(
                "{mode}: burst {:.0} W is below sustained {:.0} W",
                l.pl2_w, l.pl1_w
            ));
        }
    }
    if let legion_config::FanMode::Curve(c) = &cfg.fan {
        match legion_hal::fans::fans().iter().filter_map(|f| f.max).min() {
            Some(max) => {
                if let Err(e) = c.check_against(max) {
                    errors.push(format!("fan curve: {e}"));
                }
            }
            None => errors.push("fan curve: no controllable fans on this machine".into()),
        }
    }
    if let Some(choice) = &cfg.charge {
        let want = legion_apply::battery::normalise(choice);
        let offered = legion_hal::battery::battery()
            .map(|b| b.charge_types)
            .unwrap_or_default();
        if !offered.iter().any(|c| c == &want) {
            errors.push(format!(
                "charge: '{choice}' is not offered here ({})",
                offered.join(", ")
            ));
        }
    }
    errors
}

/// Whether `v` lies within the bounds, where a missing bound does not limit.
fn in_range(
    v: f64,
    lo: &Option<legion_hal::bounds::Bound>,
    hi: &Option<legion_hal::bounds::Bound>,
) -> bool {
    let above = match lo {
        Some(b) => v + 1e-6 >= b.watts,
        None => true,
    };
    let below = match hi {
        Some(b) => v - 1e-6 <= b.watts,
        None => true,
    };
    above && below
}

/// A configuration is a few hundred bytes; anything far larger is a mistake.
const MAX_CONFIG_BYTES: u64 = 64 * 1024;

fn read_source(src: &str) -> String {
    let read = |r: &mut dyn Read| -> std::io::Result<String> {
        let mut s = String::new();
        r.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut s)?;
        if s.len() as u64 > MAX_CONFIG_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("larger than {MAX_CONFIG_BYTES} bytes"),
            ));
        }
        Ok(s)
    };
    let r = if src == "-" {
        read(&mut std::io::stdin())
    } else {
        std::fs::File::open(src).and_then(|mut f| read(&mut f))
    };
    r.unwrap_or_else(|e| {
        eprintln!("cannot read {src}: {e}");
        std::process::exit(1);
    })
}

/// Replaces the configuration file atomically, keeping the previous version
/// as `.bak`.
fn install_text(path: &str, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = || std::fs::Permissions::from_mode(0o644);
    if std::path::Path::new(path).exists() {
        let bak = format!("{path}.bak");
        std::fs::copy(path, &bak)?;
        std::fs::set_permissions(&bak, mode())?;
    }
    let tmp = format!("{path}.new");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        // Explicit, whatever the umask: root's configuration, readable by
        // the window, writable by root alone.
        f.set_permissions(mode())?;
        f.write_all(text.as_bytes())?;
        // On disk before it replaces the old file, so a power cut leaves
        // one or the other, never an empty file.
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        if let Some(dir) = std::path::Path::new(path).parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Asks the legiond service to re-read its configuration. Goes through
/// systemd, which knows the daemon's real pid; looking a process up by name
/// would let any user's process called `legiond` take the signal instead.
/// Returns whether legiond is running and was asked.
fn reload_daemon() -> bool {
    const SYSTEMCTL: &str = "/usr/bin/systemctl";
    let active = std::process::Command::new(SYSTEMCTL)
        .args(["is-active", "--quiet", "legiond.service"])
        .status()
        .is_ok_and(|s| s.success());
    if !active {
        println!("legiond is not running; the configuration applies when it starts");
        return false;
    }
    match std::process::Command::new(SYSTEMCTL)
        .args(["reload", "legiond.service"])
        .status()
    {
        Ok(s) if s.success() => {
            println!("legiond reloaded");
            true
        }
        _ => {
            eprintln!("could not reload legiond; restart it to apply");
            false
        }
    }
}

fn config_cmd(args: &[String]) {
    let path = legion_config::DEFAULT_PATH;
    match args.get(1).map(String::as_str) {
        None | Some("show") => match std::fs::read_to_string(path) {
            Ok(t) => print!("{t}"),
            Err(e) => {
                eprintln!("cannot read {path}: {e}");
                std::process::exit(1);
            }
        },
        Some(cmd @ ("check" | "import")) => {
            let Some(src) = args.get(2) else {
                eprintln!("usage: legionc config {cmd} FILE|-");
                std::process::exit(2);
            };
            let text = read_source(src);
            let cfg = legion_config::Config::parse(&text);
            let errors = validate(&cfg);
            if !errors.is_empty() {
                eprintln!("configuration rejected:");
                for e in &errors {
                    eprintln!("  - {e}");
                }
                std::process::exit(1);
            }
            // Allowed, but easy to misread: say so on both paths.
            for w in cfg.order_warnings() {
                eprintln!("warning: {w}");
            }
            if cmd == "check" {
                println!("configuration is valid for this machine");
                return;
            }
            if let Err(e) = install_text(path, &text) {
                eprintln!("cannot install {path}: {e} (run as root)");
                std::process::exit(1);
            }
            println!("installed {path} (previous kept as {path}.bak)");
            if !reload_daemon() {
                // Installed, but nothing changed on the machine yet: the window
                // says so instead of "applied".
                std::process::exit(3);
            }
        }
        Some(other) => {
            eprintln!("unknown config command {other}: use show, check or import");
            std::process::exit(2);
        }
    }
}
