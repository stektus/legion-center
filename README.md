<img src="packaging/legion-center.svg" width="96" alt="">

# legion-center

Power and thermal control for Lenovo Legion laptops on Linux, built on
in-tree kernel interfaces only.

![The legion-center window under load](docs/window.png)

On Windows, Lenovo's own software applies a laptop's power limits whenever you
switch performance modes. On Linux nothing does, so the machine keeps whatever
the firmware wrote at boot — which on Gen 10 Legions is far below what the
hardware is built for. This project is the missing piece.

## Status

Early, but useful today.

Working:

- `legionc report` — the full picture: which RAPL zone actually constrains the
  package, what the vendor's own knobs allow, where the thermal trip is, and
  whether firmware locked the MSR limits.
- `legionc watch` — live package power, average frequency, temperature, fan
  speed, and the reason the silicon itself gives for limiting.
- `legionc test` — apply a limit, load the CPU, measure, and always restore.
- `legiond` — applies per-mode limits and follows the Fn+Q mode switch.
- Fans: auto, maximum, or a temperature curve held by `legiond`.
- GPU telemetry, without waking a sleeping GPU.
- Battery: rapid, standard or conservation charging, and health.
- `legion-center` — a desktop window with all of the above on one screen, and
  a Tune page for the limits and the fan curve.
- `legion-tray` — the current mode in the panel, as a dial lit in the mode's
  colour; switch modes and open the window from it.

Planned: per-model profiles.

## Why not an out-of-tree kernel module

Kernels 6.17 and newer ship `lenovo-wmi-other`, `lenovo-wmi-gamezone` and
`lenovo-wmi-capdata`, which expose the vendor's power, thermal and fan
interfaces through the standard `firmware-attributes` class. Everything this
project needs is already there. Avoiding a DKMS module means nothing breaks
when the kernel updates — the usual failure mode of tools in this space.

## Build and try

```sh
cargo build --release
./target/release/legionc report                 # some fields need root
./target/release/legionc bounds                 # what the firmware allows
sudo ./target/release/legionc watch 30          # live watts and limit causes
sudo ./target/release/legionc test --pl1 90 --pl2 120 -s 60
```

`test` applies the limits, loads every CPU thread, prints what the machine
actually did, and then puts the previous values back — even if it fails
halfway. It is the safe way to find out what your machine can take.

Measuring needs root for the RAPL energy counter and for `/dev/cpu/*/msr`;
load the `msr` module first if it is not loaded.

## Following the mode switch

The hotkey that changes the performance mode — **Fn+Q** on a Legion — moves the
platform profile, but on Linux nothing applies the power limits that belong to
that mode. `legiond` does: it applies the limits for the current mode, then
waits on the profile file. The kernel wakes it the instant the mode changes, so
the new limits take effect immediately, without polling.

It also re-checks every minute and puts the values back if firmware reset them,
which it does at boot and across suspend.

Limits live in one line per mode:

```text
# mode      = PL1 PL2   (watts, sustained then burst)
low-power   = 50 60
balanced    = 70 100
performance = 90 120
max-power   = 90 120
```

A mode with no line is left exactly as firmware set it, so a half-filled file
is harmless. Values outside what the machine declares are clamped, and the
daemon says so in the journal instead of quietly writing something else.

Keep the modes in Lenovo's order: each one allows at least as much as the one
below it — Quiet, Balanced, Performance, then `max-power` (Extreme). Fn+Q steps
up through them, and the firmware raises the graphics card's limit at every
step whatever this file says; on the reference machine that is 50, 80 and
100 W. A file that gives Performance less than Balanced is still accepted, but
`legionc config check`, the daemon's journal and the Tune page warn about it,
because the mode called Performance would then be the slower one for the
processor. `custom` is your own setting and is not compared.

### Install

On Arch and its derivatives, build the package:

```sh
git clone https://github.com/stektus/legion-center
cd legion-center/packaging/arch
makepkg -si
```

It installs the four programs (`legionc`, `legiond`, the `legion-center`
window and `legion-tray`), the systemd unit, the polkit action, the `msr`
module autoload, the menu entry, the tray's autostart entry, and
`/etc/legion-center.conf` — which pacman then treats as yours and never
overwrites on upgrade. Only the tray starts by itself, at login; nothing
changes a limit until you enable the daemon. Measure your values first
(below), then:

```sh
sudo systemctl enable --now legiond.service
journalctl -u legiond -f              # press Fn+Q and watch it follow
```

Elsewhere, install by hand:

```sh
cargo build --release
sudo install -Dm755 target/release/legionc target/release/legiond \
                    target/release/legion-center target/release/legion-tray -t /usr/bin/
sudo install -Dm644 packaging/legion-tray.desktop /etc/xdg/autostart/legion-tray.desktop
sudo install -Dm644 packaging/legiond.service /usr/lib/systemd/system/legiond.service
sudo install -Dm644 packaging/legion-center.conf /etc/legion-center.conf
sudo install -Dm644 packaging/legion-center-modules.conf /usr/lib/modules-load.d/legion-center.conf
sudo install -Dm644 packaging/legion-center.desktop /usr/share/applications/legion-center.desktop
sudo install -Dm644 packaging/legion-center.svg /usr/share/icons/hicolor/scalable/apps/legion-center.svg
sudo install -Dm644 packaging/io.github.stektus.legion-center.policy \
                    /usr/share/polkit-1/actions/io.github.stektus.legion-center.policy
sudo systemctl daemon-reload
```

Removing the package stops `legiond` first and returns the fans to firmware
control, so no fixed fan speed is left behind.

### Finding your values

The shipped file is measured on one machine. Measure yours before enabling:

```sh
legionc bounds                                 # what the firmware allows
sudo legionc test --pl1 90 --pl2 120 -s 120    # try, measure, restore
```

A value is right when a long test stays *power* limited with room below the
thermal trip. If the verdict mentions temperature, come down.

Measured on the reference machine (Legion Pro 5 16IRX10, i9-14900HX), worst
case AVX2 load on all 32 threads:

| PL1 / PL2 | sustained | clock | hottest | verdict |
|---|---|---|---|---|
| 45 / 30 (firmware default) | 30 W | 1450 MHz | 55 C | power limited, 42 C unused |
| 70 / 100 | 70 W | 2870 MHz | 86 C | power limited |
| 90 / 120 | 90 W | 3100 MHz | 74 C | power limited, 15 C spare |
| 110 / 150 | — | — | 97 C in 4 s | thermal, aborted |
| 135 / 195 | — | — | 97 C in 4 s | thermal, aborted |

This load is steady. Bursty real work — builds, indexing, package updates —
keeps re-entering the burst limit, and on the reference machine at 90/120 W the
package swings between about 70 and 94 C under such a mix, with the firmware
fans at 3800 rpm. That is normal for an HX part and the thermal trip is never
touched, but it is hotter than the 30 W firmware default. If that matters,
lower the burst limit or let `legiond` run a fan curve. The shipped
configuration now uses 90 / 100 W for Performance for that reason.

## The window

`legion-center` shows the mode, what the CPU and GPU are doing, what is
holding the CPU back, and the fans and battery — with every configured value
next to the measured one. In the screenshot the CPU draws 90 W against a 90 W
sustained limit, and the window says so in plain words: held back by the
sustained power limit, at 71 C, so cooling is not the constraint.

- It runs as your user. Choosing a mode goes through power-profiles-daemon,
  which needs no password, and `legiond` then applies that mode's limits — the
  same path as Fn+Q.
- Package power, clock and the limiting reason need root to measure, so
  `legiond` writes them to `/run/legion-center/state` — only while the window
  is open. Without the daemon the window says that, instead of showing stale
  numbers.
- Changing the limits, the fans or the charging policy asks for your password
  through pkexec. Through pkexec `legionc` does exactly two things — install
  a configuration given on its input, and set the charging policy — so the
  few minutes in which the password is remembered open nothing else. Every
  other writing command needs `sudo`.
- It draws in software. A GPU renderer could wake the discrete NVIDIA GPU
  just to paint a few numbers.

### Tray

`legion-tray` sits in the panel and starts at login. Its icon is a dial whose
needle points at the current mode, lit in that mode's colour — the same blue,
white and red as the light on the power button — and the tooltip gives the mode,
CPU temperature and fan speed.

- A click opens the window, and closes it if it is open. Closing the window
  does not close the tray.
- The menu switches mode, exactly like Fn+Q, and opens the Tune page; an
  open window turns to it, keeping any edits in progress.
- It reads only what any user can read, and it does not make `legiond` start
  measuring; that happens only while the window is open.

At login it waits for the panel if it starts first. If you quit it, start it again from the "Show in tray" action of the Legion
Center menu entry, or turn it off for good in your desktop's startup settings.

### Tune

![The Tune page with a fan curve](docs/tune.png)

The Tune page edits the limits of the three Fn+Q modes and the fan mode and
curve. Every slider's range is what this machine's firmware declares, burst
cannot be set below sustained, and the curve stays rising with its last point
pinned to full speed — the same rules `legionc` enforces. A machine whose
firmware declares no power bounds is offered no power sliders at all, and one
without controllable fans no fan choices. When Performance is changed,
`max-power` and `custom`, which the key does not reach, follow it.

Apply writes only the lines you changed, onto the installed file as it is at
that moment: a mode you left to the firmware stays without a line, a curve you
wrote by hand stays as written, and comments stay. The result goes to
`pkexec legionc config import -`, which checks it against the firmware's
bounds, keeps the previous file as `/etc/legion-center.conf.bak`, installs the
new one and asks systemd to reload `legiond` — no restart. If `legiond` is not
running the window says the file is saved but nothing has changed yet. With
the shipped polkit action you enter your password once and are not asked
again for a few minutes.

The same from a terminal:

```sh
legionc config                              # the installed configuration
legionc config check my.conf                # validate without installing
sudo legionc config import my.conf          # validate, install, reload legiond
```

## Battery

```sh
legionc battery                              # charge, health, cycles, policy
sudo legionc battery charge long-life        # or fast, standard
sudo legionc battery usb off                 # USB power while off or asleep
```

Charging goes through the standard `charge_types` attribute: `Fast` (rapid
charge), `Standard`, `Long_Life` (conservation, which stops well short of full
to slow wear; the exact cap is the firmware's and is not exposed). The choice,
from the command or from the window, is saved as `charge = …` in
`/etc/legion-center.conf`, and `legiond` sets it again at every start, so it
holds across reboots whatever the firmware remembers. There is no setting for
a percentage: the firmware offers only these three.

## Fans

```sh
legionc fan                       # speed, and whether firmware or a fixed target is in charge
sudo legionc fan max              # flat out, until `legionc fan auto`
sudo legionc fan auto             # hand them back to the firmware
sudo legionc fan test 3000 -s 30  # a fixed speed for a while, under a temperature guard
```

**A fan target on this hardware is a fixed speed, not a floor.** Measured: with
both fans at 2500 rpm and the CPU at 120 W, the package climbed from 78 to 93 C
in 40 seconds and the fans never moved. The firmware does not step in. Whatever
sets a fixed speed has taken over cooling, so the rules below are not options:

- A curve is accepted only if it reaches full speed by 85 C.
- At 90 C on the instantaneous reading, every fan goes to maximum, whatever
  the curve says, and stays there while the machine cools back through the
  curve's top. An unreadable temperature also means maximum, and so does a GPU
  that is awake but whose temperature cannot be read.
- The curve itself follows a smoothed temperature (about 8 s), so a compile's
  sub-second spike does not make the fans howl.
- When `legiond` stops it returns the fans to firmware auto; if it is killed
  outright, the unit's `ExecStopPost` does the same. Both paths are tested.
- `legionc fan test` always ends in auto — also on Ctrl+C, a closed terminal
  or SIGTERM — stops early at 90 C and runs at most ten minutes. The CLI
  never leaves a fixed speed behind; only the daemon holds one. `legionc test`
  likewise puts the old limits back when interrupted.

In `/etc/legion-center.conf`:

```text
fan = curve                                      # or auto (default) or max
curve = 50:1700 60:2300 70:3100 78:4200 85:5300  # temperature:rpm
```

The hotter of the CPU package and the GPU (when it is awake) drives the curve.
A call to `nvidia-smi` that does not answer in three seconds is abandoned, so
a wedged GPU cannot stall the daemon.

## GPU

`legionc report` and `legionc watch` show the discrete NVIDIA GPU's power,
enforced limit, temperature, clock and throttle reasons. They ask `nvidia-smi`
only when the PCI runtime status says the GPU is already awake, so looking
never wakes it.

The GPU's power ceiling is not settable from here. The driver reports
`Requested Power Limit: N/A`, and the firmware's GPU knobs move only in the
custom profile, which on the reference machine costs the GPU 20 W. `report`
does flag one known fault: an enforced limit under half the ceiling, which is
how the Gen 10 "GPU stuck low" problem shows up.

## What it reads, and why each one matters

| Source | What it answers |
|---|---|
| `intel-rapl-mmio:N` | the limit that is actually enforced |
| `intel-rapl:N` | the limit the MSR interface reports, often locked and inactive |
| `firmware-attributes` | the vendor's declared knobs and their safe bounds |
| Intel DTT `power_limits` | what the platform accepts |
| `IA32_CORE_PERF_LIMIT_REASONS` | whether power or heat is holding the CPU back |
| `MSR_TEMPERATURE_TARGET` | where the thermal trip really is |
| `MSR_PKG_POWER_LIMIT` bit 63 | whether firmware locked the MSR limits |
| hwmon `coretemp`, `lenovo_wmi_other` | package temperature, fan speed and fan targets |
| `nvidia-smi`, PCI runtime status | GPU state, read only when already awake |
| `platform_profile` | the current mode, and a wake-up when it changes |

Reading both RAPL families is the point. A machine can report a 140 W limit on
the disabled MSR zone while an enabled MMIO zone holds it at 30 W, and only the
`enabled` flag tells them apart.

## Safety

- Writes are clamped to the range the machine itself declares, taking the
  stricter of the Lenovo WMI attributes and Intel DTT. The code carries no
  power number for your hardware; the numbers in the shipped configuration
  are the reference machine's, measured as described above.
- A limit that is not a positive, finite number of watts is refused, in the
  configuration, on the command line and at the moment of writing.
- A source that reports `min == max` is treated as fixed, not as a floor —
  otherwise a safety check would clamp every request *up*.
- Every write is read back, and a mismatch is reported, not hidden.
- PL2 is never left below PL1.
- The thermal trip point and PROCHOT are never touched.
- `legionc set` and `test` refuse to run on battery unless given `--battery`.
  `legiond` applies the configured limits on battery too: the configuration
  is the request.
- `legiond` runs sandboxed: read-only file system apart from `/sys`, `/dev`
  and its own `/run/legion-center`, no network, and of root's capabilities
  only raw I/O, for the MSRs.
- Intel only. It needs the MMIO RAPL zone and `coretemp`, which AMD machines
  do not have; the unit does not start without the former.

## Tested on

Legion Pro 5 16IRX10 (83NN), i9-14900HX + RTX 5070 Laptop, BIOS S9CN13WW,
kernel 7.3, CachyOS.

Reports from other models are welcome — working or not. The
[model report form](https://github.com/stektus/legion-center/issues/new?template=model_report.yml)
asks for `legionc report` and `legionc bounds`, which is exactly what a model
profile is built from. Bugs and ideas have
[forms of their own](https://github.com/stektus/legion-center/issues/new/choose).

## Not affiliated with Lenovo

This is an independent project. It is not made, endorsed or supported by
Lenovo. "Lenovo", "Legion", "Legion Space" and "Vantage" are trademarks of
Lenovo, used here only to say which hardware this works with.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
