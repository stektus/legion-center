//! legionc — command line front end.
//!
//! Today it only reads. `report` prints what the machine is configured to do;
//! `watch` prints what it actually does, which is not the same thing and is
//! the whole reason this tool exists.

use legion_hal::{cpu, msr, rapl, Machine};
use std::io::Write;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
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
    println!();
    println!("`watch` needs root for the energy counter and the limit-reason register.");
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
        "{:>5}  {:>7}  {:>8}  {:>6}  {:>12}  limited by",
        "s", "watts", "avg MHz", "temp", "fans"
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

        println!(
            "{:>5.0}  {:>7}  {:>8}  {:>6}  {:>12}  {}",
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
            cause
        );
        let _ = std::io::stdout().flush();
    }
}
