//! legiond — keeps CPU power limits in step with the hardware mode switch.
//!
//! On these laptops the vendor hotkey (Fn+Q) changes the platform profile, but
//! on Linux nothing applies the per-mode power limits that go with it. The
//! firmware's own boot value stays in place in every mode, which is why a
//! Legion can sit at a third of its rated power no matter which mode is shown.
//!
//! This daemon closes that gap: it applies the limits for the current mode and
//! waits on the profile file, so the hotkey takes effect at once.

mod governor;
mod state;
mod watch;

use governor::FanGovernor;
use legion_apply::{Applier, Request};
use legion_config::{Config, ModeLimits};
use legion_hal::bounds::PowerBounds;
use legion_hal::firmware::FirmwareAttributes;
use state::{Info, Publisher};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use watch::ProfileWatcher;

/// Set from the signal handler; the main loop notices it within one tick.
static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// Set on SIGHUP, which `legionc config import` and `systemctl reload` send
/// after the configuration file changes.
static RELOAD: AtomicBool = AtomicBool::new(false);

extern "C" fn on_reload(_: libc::c_int) {
    RELOAD.store(true, Ordering::SeqCst);
}

/// SIGTERM is how systemd stops the service; SIGINT is Ctrl+C in a terminal.
/// Either way the fans must not be left at a fixed speed, so both are caught.
/// SIGHUP means "re-read the configuration".
fn install_signal_handlers() {
    let stop = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    let reload = on_reload as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // Safety: the handlers only store to atomics, which is signal safe.
    unsafe {
        libc::signal(libc::SIGTERM, stop);
        libc::signal(libc::SIGINT, stop);
        libc::signal(libc::SIGHUP, reload);
    }
}

fn apply_charge(cfg: &Config, dry_run: bool) {
    let Some(choice) = &cfg.charge else {
        return;
    };
    if dry_run {
        println!("battery: would set charging policy {choice}");
        return;
    }
    match legion_apply::battery::set_charge_type(choice) {
        Ok(t) => println!("battery: charging policy {t}"),
        Err(e) => eprintln!("battery: {e}"),
    }
}

/// While a fan curve runs, the loop wakes this often to look at temperature.
const FAN_TICK_MS: i32 = 2_000;

const DEFAULT_CONFIG: &str = legion_config::DEFAULT_PATH;
/// Firmware can quietly put its own values back, so limits are re-asserted
/// even when no mode change arrives.
const REASSERT_EVERY_MS: i32 = 60_000;

struct Options {
    config: String,
    once: bool,
    dry_run: bool,
}

fn parse_options() -> Result<Options, String> {
    let mut o = Options {
        config: DEFAULT_CONFIG.to_string(),
        once: false,
        dry_run: false,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" | "-c" => {
                o.config = it.next().ok_or("--config needs a path")?.clone();
            }
            "--once" => o.once = true,
            "--dry-run" => o.dry_run = true,
            "-h" | "--help" => {
                println!("legiond — apply Legion power limits and follow the mode switch");
                println!();
                println!("  --config PATH   default {DEFAULT_CONFIG}");
                println!("  --once          apply for the current mode and exit");
                println!("  --dry-run       say what would be written, write nothing");
                std::process::exit(0);
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(o)
}

fn apply(applier: &Applier, bounds: &PowerBounds, mode: &str, limits: ModeLimits, dry_run: bool) {
    let plan = applier.plan(
        Request {
            pl1_w: Some(limits.pl1_w),
            pl2_w: Some(limits.pl2_w),
        },
        bounds,
    );
    for note in &plan.notes {
        eprintln!("{mode}: {note}");
    }
    if dry_run {
        println!(
            "{mode}: would set PL1 {:.0} W, PL2 {:.0} W (dry run)",
            plan.pl1_w.unwrap_or_default(),
            plan.pl2_w.unwrap_or_default()
        );
        return;
    }
    match applier.apply(&plan, true) {
        Ok(after) => {
            if legion_apply::accepted(&plan, &after) {
                println!("{mode}: {after}");
            } else {
                // Worth shouting about: the limits are not what was asked for,
                // and silently reporting success would hide exactly the kind of
                // mismatch this project exists to catch.
                eprintln!("{mode}: firmware did not take the values, hardware reports {after}");
            }
        }
        Err(e) => eprintln!("{mode}: {e}"),
    }
}

fn main() -> ExitCode {
    // First of all: a reload request that arrives while starting up must not
    // kill the daemon, which is SIGHUP's default action.
    install_signal_handlers();
    let opts = match parse_options() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };

    let mut cfg = match Config::load(&opts.config) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot read {}: {e}", opts.config);
            return ExitCode::FAILURE;
        }
    };
    for p in cfg.problems.iter().chain(&cfg.order_warnings()) {
        eprintln!("{}: {p}", opts.config);
    }
    if cfg.modes.is_empty() {
        eprintln!("{}: no modes configured, nothing to do", opts.config);
        return ExitCode::FAILURE;
    }

    let applier = match Applier::new() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let bounds = PowerBounds::read(&FirmwareAttributes::read());

    let mut watcher = match ProfileWatcher::open() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("cannot watch the platform profile: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("watching {}", watcher.path.display());
    println!("zone {}", applier.zone_id());

    let mut current = watcher.current().unwrap_or_default();
    match cfg.for_mode(&current) {
        Some(l) => apply(&applier, &bounds, &current, l, opts.dry_run),
        None => println!("{current}: no limits configured for this mode, leaving it alone"),
    }

    apply_charge(&cfg, opts.dry_run);

    if opts.once {
        // A one-shot run never touches the fans: setting a fixed speed and
        // exiting would leave cooling with nobody watching the temperature.
        return ExitCode::SUCCESS;
    }

    let mut fans = FanGovernor::new(cfg.fan.clone(), opts.dry_run);
    // One short tick for everything: a fan curve needs it, and so does the
    // window when it is open. An idle 2 s poll timeout costs nothing.
    let wait_ms = FAN_TICK_MS;
    let mut since_reassert_ms = 0;
    let _ = std::fs::create_dir_all(state::STATE_DIR);
    let mut publisher = Publisher::new();
    fans.tick();

    loop {
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        if RELOAD.swap(false, Ordering::SeqCst) {
            match Config::load(&opts.config) {
                Ok(new) => {
                    for p in new.problems.iter().chain(&new.order_warnings()) {
                        eprintln!("{}: {p}", opts.config);
                    }
                    println!("configuration reloaded");
                    // Hand the fans back before the new governor takes them,
                    // so a change of fan mode never leaves a stale speed.
                    fans.release();
                    fans = FanGovernor::new(new.fan.clone(), opts.dry_run);
                    if new.charge != cfg.charge {
                        apply_charge(&new, opts.dry_run);
                    }
                    cfg = new;
                    match cfg.for_mode(&current) {
                        Some(l) => apply(&applier, &bounds, &current, l, opts.dry_run),
                        None => println!("{current}: no limits configured, leaving it alone"),
                    }
                    fans.tick();
                }
                // A broken file must not take down what is working: keep the
                // old configuration and say why.
                Err(e) => eprintln!("reload failed, keeping the previous configuration: {e}"),
            }
        }
        match watcher.wait(wait_ms) {
            Ok(Some(mode)) => {
                // sysfs can wake the waiter more than once for a single switch.
                // Re-applying identical limits is harmless but makes the log
                // read as if the mode changed twice, so skip the no-op.
                // It must not skip the rest of the loop either: something that
                // rewrites the profile often would otherwise starve the fans.
                let unchanged = mode == current
                    && cfg.for_mode(&current).is_some_and(|l| {
                        let now = applier.read();
                        matches!(now.pl1_w, Some(v) if (v - l.pl1_w).abs() < 1.0)
                            && matches!(now.pl2_w, Some(v) if (v - l.pl2_w).abs() < 1.0)
                    });
                if !unchanged {
                    if mode != current {
                        println!("mode changed to {mode}");
                        current = mode;
                    }
                    match cfg.for_mode(&current) {
                        Some(l) => apply(&applier, &bounds, &current, l, opts.dry_run),
                        None => println!("{current}: no limits configured, leaving it alone"),
                    }
                }
            }
            // Timed out (or interrupted by a signal).
            Ok(None) => {
                since_reassert_ms += wait_ms;
            }
            Err(e) => {
                eprintln!("watch failed: {e}");
                fans.release();
                return ExitCode::FAILURE;
            }
        }

        if since_reassert_ms >= REASSERT_EVERY_MS {
            since_reassert_ms = 0;
            // Re-assert in case firmware reset the values behind us.
            if let Some(l) = cfg.for_mode(&current) {
                let now = applier.read();
                // Written with matches! rather than is_none_or to keep the
                // stated minimum Rust version reachable for distro packaging.
                let drifted = !matches!(now.pl1_w, Some(v) if (v - l.pl1_w).abs() < 1.0)
                    || !matches!(now.pl2_w, Some(v) if (v - l.pl2_w).abs() < 1.0);
                if drifted {
                    println!("{current}: limits drifted to {now}, re-applying");
                    apply(&applier, &bounds, &current, l, opts.dry_run);
                }
            }
        }

        fans.tick();
        let limits = applier.read();
        publisher.tick(&Info {
            mode: &current,
            pl1_w: limits.pl1_w,
            pl2_w: limits.pl2_w,
            fan: fans.mode_name(),
        });
    }

    println!("stopping");
    fans.release();
    ExitCode::SUCCESS
}
