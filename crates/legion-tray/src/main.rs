//! legion-tray — the mode at a glance, from the panel.
//!
//! The icon is a dial whose needle points at the current mode, lit in that
//! mode's colour like the light on the power button. A click opens the window,
//! or closes it if it is open, so closing the window never loses the app —
//! the tray stays. The menu switches modes the same way Fn+Q does, through
//! power-profiles-daemon, and legiond then applies the limits.
//!
//! It reads only what any user may read, and its process name is not the
//! window's, so it does not make legiond start measuring.

use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, RadioGroup, RadioItem, StandardItem};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// (platform profile, label, power-profiles-daemon name)
const MODES: [(&str, &str, &str); 3] = [
    ("low-power", "Quiet", "power-saver"),
    ("balanced", "Balanced", "balanced"),
    ("performance", "Performance", "performance"),
];

/// Dial icons, one per mode, generated from assets/tray-*.svg with
/// `rsvg-convert -w N -h N tray-MODE.svg | magick - -depth 8 rgba:MODE-N.rgba`.
const ICONS: [(&[u8], &[u8]); 3] = [
    (
        include_bytes!("../assets/quiet-32.rgba"),
        include_bytes!("../assets/quiet-64.rgba"),
    ),
    (
        include_bytes!("../assets/balanced-32.rgba"),
        include_bytes!("../assets/balanced-64.rgba"),
    ),
    (
        include_bytes!("../assets/performance-32.rgba"),
        include_bytes!("../assets/performance-64.rgba"),
    ),
];

const WINDOW: &str = "legion-center";

/// The StatusNotifierItem spec wants ARGB32 in network byte order.
fn argb(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|p| [p[3], p[0], p[1], p[2]])
        .collect()
}

/// This user's process with that name. Another user's window is not ours to
/// close, and must not make the click do nothing.
fn pid_of(comm: &str) -> Option<i32> {
    use std::os::unix::fs::MetadataExt;
    let me = std::process::id() as i32;
    // Safety: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    std::fs::read_dir("/proc")
        .ok()?
        .flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.uid() == uid))
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .filter(|&pid| pid != me)
        .find(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .map(|c| c.trim() == comm)
                .unwrap_or(false)
        })
}

/// Holds a lock for as long as this tray runs, so a second one started at
/// the same moment (autostart and a click, say) exits instead of both seeing
/// each other and both exiting. The lock goes with the process.
fn single_instance() -> bool {
    use std::os::fd::IntoRawFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let path = std::path::Path::new(&dir).join("legion-tray.lock");
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
    else {
        return true;
    };
    let fd = file.into_raw_fd();
    // Safety: a valid descriptor, deliberately kept open until exit.
    unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Starts a program and reaps it in the background when it ends.
fn spawn(program: &str, args: &[&str]) {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    // On Wayland a newly started window may only take focus with the token
    // the panel handed to this click.
    if let Some(token) = ksni::current_xdg_activation_token() {
        cmd.env("XDG_ACTIVATION_TOKEN", token);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("could not start {program}: {e}"),
    }
}

fn open_window(args: &[&str]) {
    if pid_of(WINDOW).is_none() {
        spawn(WINDOW, args);
    }
}

fn close_window() {
    if let Some(pid) = pid_of(WINDOW) {
        // Safety: sending a signal to a pid we just looked up; at worst it has
        // already exited and the call fails harmlessly.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

/// What the tray shows. Compared between refreshes so the panel is only told
/// about real changes.
#[derive(Clone, PartialEq)]
struct Snapshot {
    mode: String,
    cpu_c: Option<i64>,
    fans: Vec<u64>,
    window_open: bool,
}

impl Snapshot {
    fn read() -> Self {
        let p = legion_hal::profile::Profiles::read();
        Self {
            mode: p.class_active.or(p.active).unwrap_or_default(),
            cpu_c: legion_hal::thermal::package_temp_c().map(|t| t.round() as i64),
            fans: legion_hal::fans::fans()
                .iter()
                .filter_map(|f| f.rpm)
                .collect(),
            window_open: pid_of(WINDOW).is_some(),
        }
    }

    fn mode_index(&self) -> Option<usize> {
        MODES.iter().position(|(m, _, _)| *m == self.mode)
    }
}

struct LegionTray {
    now: Snapshot,
    quit: Arc<AtomicBool>,
}

impl ksni::Tray for LegionTray {
    fn id(&self) -> String {
        "legion-center".into()
    }

    fn title(&self) -> String {
        "Legion Center".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn icon_name(&self) -> String {
        // Used only if a host ignores pixmaps, or for a mode we do not know.
        "legion-center".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let Some(i) = self.now.mode_index() else {
            return Vec::new();
        };
        let (small, large) = ICONS[i];
        vec![
            ksni::Icon {
                width: 32,
                height: 32,
                data: argb(small),
            },
            ksni::Icon {
                width: 64,
                height: 64,
                data: argb(large),
            },
        ]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let mode = self
            .now
            .mode_index()
            .map(|i| MODES[i].1)
            .unwrap_or("Custom");
        let mut parts = vec![mode.to_string()];
        if let Some(t) = self.now.cpu_c {
            parts.push(format!("CPU {t} °C"));
        }
        if let Some(max) = self.now.fans.iter().max() {
            parts.push(format!("fans {max} rpm"));
        }
        ksni::ToolTip {
            title: "Legion Center".into(),
            description: parts.join(" · "),
            ..Default::default()
        }
    }

    /// A click toggles the window.
    fn activate(&mut self, _x: i32, _y: i32) {
        if self.now.window_open {
            close_window();
        } else {
            open_window(&[]);
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let selected = self.now.mode_index().unwrap_or(usize::MAX);
        vec![
            StandardItem {
                label: if self.now.window_open {
                    "Close Legion Center".into()
                } else {
                    "Open Legion Center".into()
                },
                activate: Box::new(|t: &mut Self| t.activate(0, 0)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            RadioGroup {
                selected,
                select: Box::new(|_: &mut Self, i: usize| {
                    if let Some((_, _, ppd)) = MODES.get(i) {
                        spawn("powerprofilesctl", &["set", ppd]);
                    }
                }),
                options: MODES
                    .iter()
                    .map(|(_, label, _)| RadioItem {
                        label: label.to_string(),
                        ..Default::default()
                    })
                    .collect(),
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Tune limits and fans…".into(),
                activate: Box::new(|_: &mut Self| match pid_of(WINDOW) {
                    // An open window turns to the page itself, keeping any
                    // edits in progress, rather than being closed and reopened.
                    // Safety: signalling our own process; at worst it is gone.
                    Some(pid) => unsafe {
                        libc::kill(pid, libc::SIGUSR1);
                    },
                    None => open_window(&["--tune"]),
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit tray".into(),
                activate: Box::new(|t: &mut Self| t.quit.store(true, Ordering::SeqCst)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn main() {
    if !single_instance() {
        eprintln!("legion-tray is already running");
        return;
    }
    let quit = Arc::new(AtomicBool::new(false));
    let tray = LegionTray {
        now: Snapshot::read(),
        quit: Arc::clone(&quit),
    };
    // At login the tray may start before the panel that hosts it; wait for
    // the panel instead of giving up.
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("no system tray to sit in: {e}");
            std::process::exit(1);
        }
    };

    // Everything shown is a cheap sysfs read, so polling once a second is
    // simpler and lighter than a watcher per source.
    let mut last = Snapshot::read();
    while !quit.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_secs(1));
        let fresh = Snapshot::read();
        if fresh != last {
            last = fresh.clone();
            handle.update(|t| t.now = fresh);
        }
    }
    handle.shutdown().wait();
}
